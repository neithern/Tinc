//! 界面绘制入口与模块聚合（基础原语拆分到 `view/{text,widgets,card,chrome}`，保留 `editor`/`workspace` 适配层）。

pub(in crate::view) use std::borrow::Cow;

pub(in crate::view) use cpui_render::{Color, Font, Frame, Rect, Stroke};
pub(in crate::view) use unicode_segmentation::UnicodeSegmentation;

pub(in crate::view) use crate::app::App;
pub(in crate::view) use crate::field::{FieldView, TextField};
pub(in crate::view) use crate::icons;
pub(in crate::view) use crate::theme::*;

mod card;
mod chrome;
mod text;
#[cfg(test)]
mod tests;
mod widgets;

pub(in crate::view) use {card::*, chrome::*, text::*, widgets::*};
pub(crate) use card::CARD_SHADOW;
pub(crate) use text::TextLayoutCache;

/// 等宽复杂文字整形模块（内化自 Winc `winc-app`）。
pub(in crate::view) mod shaped;

/// 通用设置控件（分段控件、下拉选框、开关等，内化自 Winc `winc-app`）。
#[allow(dead_code)]
pub(in crate::view) mod controls;

/// 单行/多行输入框绘制模块（内化自 Winc `winc-app`）。
#[allow(dead_code)]
pub(in crate::view) mod fields;

pub(in crate::view) use fields::draw_bar_field;

pub(crate) mod agent_icons;
pub(in crate::view) mod agent_panel;
pub(in crate::view) mod confirm;
pub(in crate::view) mod popup_menu;
pub(in crate::view) mod settings;
pub(crate) use settings::{
    about_logo_rect, clear_about_logo_caches,
    overlay_card_shadow_rect as settings_overlay_shadow_rect, settings_body_y_bounds,
    settings_layout_geom, settings_row_state_hash, settings_scroll_raster_rect,
    settings_visual_diff_supported,
};
#[cfg(not(target_os = "macos"))]
pub(crate) use settings::window_icon_rgba;
pub(crate) mod terminal;
pub(in crate::view) mod tooltip;

/// 供零拷贝挂载的 `winc-app/src/view/controls.rs` 引用的最小颜色适配层。
mod workspace {
    pub(in crate::view) mod panel {
        pub(in crate::view) use super::super::{over, segment_colors};
    }
}

/// 供零拷贝挂载的 `winc-app/src/view/terminal/grid.rs` 调用的网格字形与组字光标适配模块。
pub(in crate::view) mod editor {
    use cpui_render::{Color, Font, Frame, Rect};
    use winc_core::text;

    use crate::app::App;
    use crate::view::shaped::{self, SHAPED_RUN};

    /// 一段连字最多的字符数（与上游 `winc-app/src/view/editor/glyphs.rs` 保持一致）。
    const LIGATURE_RUN: usize = 128;
    /// 标签连字方括号内最多的字符数（如 `[INFO]`、`[FIXME]`）。
    const LIGATURE_TAG: usize = 7;

    /// 返回从 `col` 起的一段连字的末尾（不含），供内化的 `terminal/grid.rs` 调用。
    pub(in crate::view) fn ligature_at(
        chars: &[char],
        col: usize,
        (limit, symbol_limit): (usize, usize),
        shaped_until: &mut usize,
    ) -> Option<usize> {
        // 整段未形成连字也不能再单独尝试它的后缀，否则会丢失字体用来禁止连字的前文。
        if col < *shaped_until {
            return None;
        }
        let end = ligature_tag(chars, col, limit)
            .or_else(|| ligature_run(chars, col, limit.min(symbol_limit)))?;
        *shaped_until = end;
        Some(end)
    }

    fn ligature_run(chars: &[char], col: usize, limit: usize) -> Option<usize> {
        let limit = limit.min(chars.len()).min(col + LIGATURE_RUN);
        let len = (col..limit)
            .take_while(|&i| {
                chars[i].is_ascii_punctuation()
                    && (i == col || ligature_tag(chars, i, limit).is_none())
            })
            .count();
        (len >= 2).then_some(col + len)
    }

    fn ligature_tag(chars: &[char], col: usize, limit: usize) -> Option<usize> {
        if chars.get(col) != Some(&'[') {
            return None;
        }
        let limit = limit.min(chars.len()).min(col + LIGATURE_TAG + 2);
        let inner = chars.get(col + 1..limit)?;
        let len = inner
            .iter()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .count();
        let closed = inner.get(len) == Some(&']');
        (closed && len >= 2 && inner[0].is_ascii_uppercase()).then_some(col + len + 2)
    }

    /// 返回 `chars` 中各字符在等宽网格上占的格数，用于输入法组字预览。
    pub(in crate::view) fn loose_cells(chars: &[char], tab_width: usize) -> Vec<usize> {
        let mut behind = text::Behind::default();
        let mut cells = 0;
        chars
            .iter()
            .enumerate()
            .map(|(col, &c)| {
                let before = |back: usize| col.checked_sub(back).map(|k| chars[k]);
                let member = winc_emoji::joined((before(2), before(1)), c);
                let width = behind.cells(c, cells, tab_width);
                let width = if member { width } else { width.max(1) };
                cells += width;
                width
            })
            .collect()
    }

    /// 在等宽网格上绘制从 `chars[col]` 起的一个单位（支持 emoji 序列与复杂文字整形）。
    pub(in crate::view) fn draw_grid_char(
        frame: &mut Frame<'_>,
        (font, cell, slot): (Font, f32, f32),
        (x, baseline): (f32, f32),
        (chars, col): (&[char], usize),
        color: Color,
        clip: Rect,
    ) -> usize {
        let slice = &chars[col..];
        let c = slice[0];
        let next = slice.get(1).copied();
        if !next.is_some_and(|next| winc_emoji::may_join(c, next)) {
            let shaped_fn = text::shaping::needs_shaping;
            if (shaped_fn(c) || next.is_some_and(shaped_fn))
                && let Some(len) = draw_shaped(frame, (font, cell), (x, baseline), slice, color, clip)
            {
                return len;
            }
            frame.cell_char(
                font,
                (x, baseline),
                if slot > 0.0 { slot } else { cell },
                1,
                c,
                color,
                clip,
            );
            return 1;
        }
        let len = winc_emoji::sequence_len(slice.iter().copied());
        let span = text::sequence_cells(slice[..len].iter().copied(), 0, 1).max(1);
        let unit: String = slice[..len].iter().collect();
        if len == 1 || !frame.cell_sequence(font.size, (x, baseline), cell, span, &unit, color, clip) {
            frame.cell_char(font, (x, baseline), cell, span, c, color, clip);
        }
        len
    }

    fn draw_shaped(
        frame: &mut Frame<'_>,
        font: (Font, f32),
        at: (f32, f32),
        chars: &[char],
        color: Color,
        clip: Rect,
    ) -> Option<usize> {
        let run = SHAPED_RUN.min(chars.len());
        let len = 1 + chars[1..run]
            .iter()
            .take_while(|&&c| shaped::joins(c))
            .count();
        if len == 1 && !text::shaping::needs_shaping(chars[0]) {
            return None;
        }
        let mut buf = [0; SHAPED_RUN * 4];
        let mut bytes = 0;
        for &c in &chars[..len] {
            bytes += c.encode_utf8(&mut buf[bytes..]).len();
        }
        let run = std::str::from_utf8(&buf[..bytes]).unwrap_or_default();
        let more = chars.get(len).is_some_and(|&c| shaped::joins(c));
        let cells_of = |c| text::char_cells(c, 0, 1);
        let drawn = shaped::draw_shaped_run(frame, font, at, run, cells_of, (true, more), color, clip);
        let count = run[..drawn].chars().count();
        (count > 0).then_some(count)
    }

    /// 返回按格排列的组字文字 `text` 中输入法光标的横坐标。
    pub(in crate::view) fn preedit_cursor_x(
        app: &App,
        text: &str,
        cells: &[usize],
        x: f32,
        cell: f32,
    ) -> Option<f32> {
        let before = text[..app.preedit_cursor(text)?].chars().count();
        Some(x + cells[..before].iter().sum::<usize>() as f32 * cell)
    }
}

/// 绘制一帧 Tinc 窗口：独立设置窗口只绘制设置界面；主窗口绘制左侧 Agent 边栏、顶栏标签、终端窗格、查找条及统一悬停工具提示。
pub(crate) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let full = Rect::new(0.0, 0.0, app.window_host.window_geometry.window_size.0, app.window_host.window_geometry.window_size.1);
    app.runtime_caches.render_cache.activity.begin_frame(app.is_partial_frame());
    // 由 `Renderer::base_next_frame` 预声明的窗格底色必须作为帧首绘制；匹配时立即返回，
    // 否则由 `Frame::base` 在当前裁剪区域内补画一次，保证与纯视图层渲染结果一致。
    if !app.runtime_caches.render_cache.scratch.base_surfaces.is_empty() {
        let base = std::mem::take(&mut app.runtime_caches.render_cache.scratch.base_surfaces);
        frame.base(&base);
        app.runtime_caches.render_cache.scratch.base_surfaces = base;
    }
    if !app.is_partial_frame() {
        app.ime.cursor = None;
        app.runtime_caches.render_cache.scrollbars.begin_frame();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let clip_radius = if app.uses_wayland_rounded_corners() {
        crate::wayland_shadow::WAYLAND_CORNER_RADIUS / app.ui_zoom_factor()
    } else {
        0.0
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    if clip_radius > 0.0 {
        // 在透明 `ARGB8888` 表面上用 `within_rounded` 对整窗做抗锯齿圆角裁剪，
        // 四个角的外侧像素恢复为全透明，与下方 `wl_subsurface` 外阴影无缝衔接。
        frame.within_rounded(full, clip_radius, (0, 0), (0, 0, i32::MAX, i32::MAX), |frame| {
            draw_contents(app, frame, full);
            draw_window_border(app, frame, full, clip_radius);
        });
        return;
    }
    draw_contents(app, frame, full);
    #[cfg(not(target_os = "macos"))]
    draw_window_border(app, frame, full, 0.0);
}

/// 将 `Frame::damage_rect()` 返回的物理像素裁剪范围保守换算为逻辑矩形（向外扩 2 逻辑像素，
/// 覆盖图标居中取整、物理像素舍入与抗锯齿边缘），用于自绘位图/图标在 partial pass 中的整块跳过。
pub(in crate::view) fn damage_clip_rect(frame: &Frame<'_>) -> Rect {
    damage_rect_in_logical(frame.damage_rect(), frame.scale())
}

fn damage_rect_in_logical(dirty: cpui_render::PixelRect, scale: f32) -> Rect {
    if dirty.width == 0 || dirty.height == 0 {
        return Rect::new(0.0, 0.0, 0.0, 0.0);
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    const MARGIN: f32 = 2.0;
    let x0 = dirty.x as f32 / scale - MARGIN;
    let y0 = dirty.y as f32 / scale - MARGIN;
    let x1 = dirty.x.saturating_add(dirty.width) as f32 / scale + MARGIN;
    let y1 = dirty.y.saturating_add(dirty.height) as f32 / scale + MARGIN;
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// 设置浮层打开时，底层背景是否正在播放不能复用背景快照的动画。
///
/// 供 `view::draw_contents` 与局部脏区判定共享，避免两处对“何时缓存 backdrop”的条件漂移。
pub(crate) fn settings_overlay_bg_animating(app: &App) -> bool {
    app.tabs_state.agent_panel.motion.is_some()
        || !app.tabs_state.pane_ui.external_writes.is_empty()
        || !app.tabs_state.pane_ui.bell_flashes.is_empty()
        || app.transport_state.paste_state.upload_progress.is_some()
}

/// 设置浮层背景快照当前是否可用：无底层动画且快照完整覆盖 `full` 逻辑区域。
pub(crate) fn settings_backdrop_covers(app: &App, full: Rect, scale: f32) -> bool {
    !settings_overlay_bg_animating(app)
        && app.settings.backdrop.as_ref().is_some_and(|base| base.covers(full, scale))
}

fn draw_contents(app: &mut App, frame: &mut Frame<'_>, full: Rect) {
    if app.window_host.flags.is_settings_window {
        app.settings.backdrop = None;
        settings::draw(app, frame, false);
        if app.window_host.confirm.is_some() {
            confirm::draw(app, frame);
            tooltip::draw(app, frame);
        } else if app.window_host.popup_menu.is_some() {
            popup_menu::draw(app, frame);
        } else {
            tooltip::draw(app, frame);
        }
        return;
    }
    let bg_animating = settings_overlay_bg_animating(app);
    if app.settings.open && app.window_host.confirm.is_none() {
        if settings_backdrop_covers(app, frame.bounds(), frame.scale())
            && let Some(base) = app.settings.backdrop.take()
        {
            frame.restore(&base, app.theme_state.palette.scrim_strong.alpha(0.0));
            app.settings.backdrop = Some(base);
            settings::draw(app, frame, false);
            if app.window_host.popup_menu.is_some() {
                popup_menu::draw(app, frame);
            } else {
                tooltip::draw(app, frame);
            }
            return;
        }
        draw_window_chrome_bg(app, frame, full);
        agent_panel::draw(app, frame);
        terminal::draw(app, frame);
        frame.rect(full, app.theme_state.palette.scrim_strong);
        if bg_animating {
            app.settings.invalidate_backdrop();
        } else {
            app.settings.backdrop = Some(frame.capture(frame.bounds()));
            app.settings.backdrop_at = Some(std::time::Instant::now());
        }
        settings::draw(app, frame, false);
        if app.window_host.popup_menu.is_some() {
            popup_menu::draw(app, frame);
        } else {
            tooltip::draw(app, frame);
        }
        return;
    }
    app.settings.invalidate_backdrop();
    draw_window_chrome_bg(app, frame, full);
    let partial = app.is_partial_frame();
    if !partial {
        app.runtime_caches.render_cache.animated_header_dots.clear_all();
        app.runtime_caches.render_cache.animated_sidebar_dots.clear_all();
    }
    if !partial || app.agent_sidebar_card_rect().is_some_and(|r| frame.damaged(r)) {
        agent_panel::draw(app, frame);
    }
    terminal::draw(app, frame);
    if !app.settings.open && app.window_host.confirm.is_none() {
        agent_panel::draw_popover(app, frame);
    }
    if app.settings.open {
        settings::draw(app, frame, true);
    }
    if app.window_host.confirm.is_some() {
        confirm::draw(app, frame);
        tooltip::draw(app, frame);
    } else if app.window_host.popup_menu.is_some() {
        popup_menu::draw(app, frame);
    } else {
        tooltip::draw(app, frame);
    }
}
