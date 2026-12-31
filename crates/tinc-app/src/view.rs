//! 界面绘制（镜像 `winc-app/src/view.rs` 结构，共用基础绘制原语）。

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::App;
use crate::field::{FieldView, TextField};
use crate::icons;
use crate::theme::*;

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
pub(crate) use settings::about_logo_rect;
pub(crate) use settings::clear_about_logo_caches;
pub(crate) use settings::overlay_card_shadow_rect as settings_overlay_shadow_rect;
pub(crate) use settings::settings_layout_geom as settings_layout_geom;
pub(crate) use settings::settings_row_state_hash as settings_row_state_hash;
pub(crate) use settings::settings_body_y_bounds;
pub(crate) use settings::settings_scroll_raster_rect as settings_scroll_raster_rect;
pub(crate) use settings::settings_visual_diff_supported as settings_visual_diff_supported;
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

/// 计算窗口外缘 1px 边框（含抗锯齿留白 `edge = 2.0`）与圆角区域的脏区测试矩形。
#[cfg(any(test, not(target_os = "macos")))]
fn window_border_rects(full: Rect, clip_radius: f32) -> ([Rect; 4], Option<[Rect; 4]>) {
    let edge = 2.0_f32.min(full.w * 0.5).min(full.h * 0.5);
    let edges = [
        Rect::new(full.x, full.y, full.w, edge),
        Rect::new(full.x, full.bottom() - edge, full.w, edge),
        Rect::new(full.x, full.y, edge, full.h),
        Rect::new(full.right() - edge, full.y, edge, full.h),
    ];
    let corners = (clip_radius > 0.0).then(|| {
        let c = (clip_radius + 1.0).min(full.w * 0.5).min(full.h * 0.5);
        [
            Rect::new(full.x, full.y, c, c),
            Rect::new(full.right() - c, full.y, c, c),
            Rect::new(full.x, full.bottom() - c, c, c),
            Rect::new(full.right() - c, full.bottom() - c, c, c),
        ]
    });
    (edges, corners)
}

#[cfg(not(target_os = "macos"))]
fn window_border_damaged(frame: &Frame<'_>, full: Rect, clip_radius: f32) -> bool {
    let (edges, corners) = window_border_rects(full, clip_radius);
    edges.iter().any(|&r| frame.damaged(r))
        || corners.is_some_and(|cs| cs.iter().any(|&r| frame.damaged(r)))
}

/// 非 macOS 无边框窗口外缘 1px 细边框（最大化与全屏时隐藏；Wayland 浮动窗使用抗锯齿圆角描边）。
#[cfg(not(target_os = "macos"))]
fn draw_window_border(app: &App, frame: &mut Frame<'_>, full: Rect, clip_radius: f32) {
    let suppress = app
        .window_host
        .window
        .as_ref()
        .is_some_and(|w| w.is_maximized() || w.fullscreen().is_some());
    if suppress || full.w <= 2.0 || full.h <= 2.0 {
        return;
    }
    if app.is_partial_frame() && !window_border_damaged(frame, full, clip_radius) {
        return;
    }
    let border = app.theme_state.palette.separator;
    if clip_radius > 0.0 {
        frame.stroke_rounded(
            full.inset(0.5, 0.5),
            (clip_radius - 0.5).max(0.0),
            cpui_render::StrokeStyle::new(1.0),
            border,
            full,
        );
        return;
    }
    frame.rect(Rect::new(full.x, full.y, full.w, 1.0), border);
    frame.rect(Rect::new(full.x, full.bottom() - 1.0, full.w, 1.0), border);
    frame.rect(Rect::new(full.x, full.y + 1.0, 1.0, full.h - 2.0), border);
    frame.rect(
        Rect::new(full.right() - 1.0, full.y + 1.0, 1.0, full.h - 2.0),
        border,
    );
}

/// 绘制窗口外框底色：
/// - 不透明 renderer 已由 `cpui-render` 在绘制回调前铺满背景，这里不再整窗重复填色；
/// - 透明 renderer 模式（含逐像素透明与 Wayland 100% 不透明圆角裁剪）仅绘制 `body_rect()` 四周的外框条带，
///   避免对终端窗格区域的大面积二次覆写（Overdraw）及二次 Alpha 叠加。
fn draw_window_chrome_bg(app: &App, frame: &mut Frame<'_>, full: Rect) {
    let chrome_bg = app.chrome_frame_bg();
    if !app.renderer_is_transparent() {
        // 不透明 renderer 在进入用户绘制回调前已用相同 `frame_bg` 铺满背景（或 base 层），
        // 这里不再重复整窗 surface，避免每帧一次满窗 Overdraw。
        return;
    }
    let body = app.body_rect();
    let top_h = (body.y - full.y).max(0.0);
    if top_h > 0.0 {
        frame.surface(Rect::new(full.x, full.y, full.w, top_h), chrome_bg);
    }
    let bottom_h = (full.bottom() - body.bottom()).max(0.0);
    if bottom_h > 0.0 {
        frame.surface(Rect::new(full.x, body.bottom(), full.w, bottom_h), chrome_bg);
    }
    let left_w = (body.x - full.x).max(0.0);
    if left_w > 0.0 && body.h > 0.0 {
        frame.surface(Rect::new(full.x, body.y, left_w, body.h), chrome_bg);
    }
    let right_w = (full.right() - body.right()).max(0.0);
    if right_w > 0.0 && body.h > 0.0 {
        frame.surface(Rect::new(body.right(), body.y, right_w, body.h), chrome_bg);
    }
}

/// 返回文本在 `rect` 内垂直居中时的基线 y 坐标（逻辑像素，按当前 `scale` 对齐到物理像素，
/// 确保 `scroll_next_frame` 搬移后的旧行与新绘行的亚像素基线完全一致）。
pub(in crate::view) fn baseline_in(rect: Rect, ascent: f32, descent: f32, scale: f32) -> f32 {
    crate::app::scroll_blit::snap_to_pixel(
        rect.y + (rect.h - (ascent + descent)) / 2.0 + ascent,
        scale,
    )
}

/// 返回字号为 `size` 的界面文本的视觉中心在基线上方的高度（逻辑像素）。
fn optical_center(app: &App, size: f32) -> f32 {
    let k = size / app.theme_state.fonts.ui;
    (app.theme_state.metrics.ui.x_height + app.theme_state.metrics.ui.cap_height) * k / 4.0
}

/// 返回字号为 `size` 的界面文本在 `row` 内垂直居中时的基线 y 坐标（逻辑像素，取整）。
pub(in crate::view) fn ui_baseline(app: &App, row: Rect, size: f32) -> f32 {
    (row.y + row.h / 2.0 + optical_center(app, size)).round()
}

/// 在 `row` 内垂直居中绘制一段字号为 `size` 的界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn label(
    frame: &mut Frame<'_>,
    app: &App,
    size: f32,
    (x, row): (f32, Rect),
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    let baseline = ui_baseline(app, row, size);
    frame.text(Font::ui(size), (x, baseline), text, color, clip)
}

/// 在 `rect` 内垂直居中绘制没有小写字母的界面文本（快捷键、数字等）。
pub(in crate::view) fn caps_label(
    frame: &mut Frame<'_>,
    app: &App,
    size: f32,
    (x, rect): (f32, Rect),
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    let baseline = if text.chars().any(|c| c >= '\u{2E80}') {
        ui_baseline(app, rect, size)
    } else {
        let cap = app.theme_state.metrics.ui.cap_height * size / app.theme_state.fonts.ui;
        (rect.y + rect.h / 2.0 + cap / 2.0).round()
    };
    frame.text(Font::ui(size), (x, baseline), text, color, clip)
}

/// 在 `row` 内按正文字号垂直居中绘制一段界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn ui_text(
    frame: &mut Frame<'_>,
    app: &App,
    x: f32,
    row: Rect,
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    label(frame, app, app.theme_state.fonts.ui, (x, row), text, color, clip)
}

/// 在 `row` 内按小字号垂直居中绘制一段界面文本，返回文本末尾的 x 坐标。
pub(in crate::view) fn ui_text_small(
    frame: &mut Frame<'_>,
    app: &App,
    x: f32,
    row: Rect,
    text: &str,
    color: Color,
    clip: Rect,
) -> f32 {
    label(frame, app, app.theme_state.fonts.ui_small, (x, row), text, color, clip)
}

pub(in crate::view) fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

/// 绘制按钮底色：按下（`on`）时用中性的选中色，悬停时再叠加一层浅色。
///
/// 统一按钮圆角规则：正方形单图标按钮用圆形（`h / 2`），其余宽按钮用默认圆角矩形（`RADIUS_ROW`）。
pub(in crate::view) fn draw_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    clip: Rect,
    hovered: bool,
    on: bool,
) {
    let radius = if (rect.w - rect.h).abs() <= 1.0 {
        rect.h / 2.0
    } else {
        RADIUS_ROW
    };
    if on {
        frame.rect_clipped(rect, radius, p.selected_inactive, clip);
    }
    if hovered {
        frame.rect_clipped(rect, radius, p.hover, clip);
    }
}

/// 非 macOS 顶栏窗口控制按钮（菜单 / 最小化 / 最大化或还原 / 关闭）。
#[cfg(not(target_os = "macos"))]
pub(in crate::view) fn draw_window_control_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    clip: Rect,
    control: crate::linux_chrome::WindowControl,
    hovered: bool,
    maximized: bool,
) {
    use crate::linux_chrome::WindowControl;
    let c = center(rect);
    let color = if control == WindowControl::Close && hovered {
        frame.rect_clipped(rect, rect.h / 2.0, p.error, clip);
        Color::hex(0xFFFFFF)
    } else {
        draw_button(frame, p, rect, clip, hovered, false);
        if hovered { p.text } else { p.text_muted }
    };
    match control {
        WindowControl::Menu => {
            let hw = 5.5;
            let dy = 3.5;
            let strokes = [
                Stroke::Line(c.0 - hw, c.1 - dy, c.0 + hw, c.1 - dy),
                Stroke::Line(c.0 - hw, c.1, c.0 + hw, c.1),
                Stroke::Line(c.0 - hw, c.1 + dy, c.0 + hw, c.1 + dy),
            ];
            frame.stroke(&strokes, 1.25, color, clip);
        }
        WindowControl::Minimize => icons::minimize(frame, c, 9.0, color, clip),
        WindowControl::Maximize => icons::maximize(frame, c, 9.0, maximized, color, clip),
        WindowControl::Close => icons::close(frame, c, 8.0, color, clip),
    }
}

/// 文本胶囊操作按钮的视觉语义（统一 Toast 动作按钮、设置页右侧操作按钮与确认对话框按钮）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum PillButtonRole {
    /// 主操作按钮（主题强调填充色 + 白色文字）。
    Primary,
    /// 危险操作按钮（错误红色填充 + 白色文字）。
    Destructive,
    /// 次要操作按钮（中性浅底，悬停加深，与 Winc `ButtonRole::Normal` 一致）。
    Secondary,
}

/// 按 `ui_small` 字体测量文本胶囊操作按钮的建议宽度。
pub(in crate::view) fn pill_button_width(
    frame: &mut Frame<'_>,
    app: &App,
    label: &str,
    h_pad: f32,
    min_w: f32,
) -> f32 {
    (frame.measure(Font::ui(app.theme_state.fonts.ui_small), label) + h_pad)
        .max(min_w)
        .ceil()
}

/// 胶囊圆角文本按钮渲染参数。
#[derive(Clone, Copy)]
pub(in crate::view) struct PillButton<'a> {
    pub(in crate::view) rect: Rect,
    pub(in crate::view) label: &'a str,
    pub(in crate::view) role: PillButtonRole,
    pub(in crate::view) hovered: bool,
    pub(in crate::view) enabled: bool,
}

/// 绘制全胶囊圆角文本操作按钮。
pub(in crate::view) fn draw_pill_button(
    app: &App,
    frame: &mut Frame<'_>,
    btn: PillButton<'_>,
    clip: Rect,
) {
    let PillButton {
        rect,
        label,
        role,
        hovered,
        enabled,
    } = btn;
    let p = &*app.theme_state.palette;
    let active_hover = enabled && hovered;
    let (fill, text_color) = match role {
        PillButtonRole::Primary => {
            // 浅色主题下主按钮使用 `p.accent` 以与开关胶囊同色（避免 GitHub Light 下 `accent_fill` 变绿、开关为蓝的色相分裂）；
            // 深色主题下使用 `p.accent_fill` 保证纯白文字对比度（各深色主题的 `accent` 与 `accent_fill` 均为同色系）。
            let base = if p.dark { p.accent_fill } else { p.accent };
            let fill = if !enabled {
                base.alpha(0.45)
            } else if active_hover {
                base.alpha(0.85)
            } else {
                base
            };
            let fg = if enabled {
                p.text_on_accent
            } else {
                p.text_on_accent.alpha(0.7)
            };
            (fill, fg)
        }
        PillButtonRole::Destructive => {
            let fill = if enabled {
                p.danger_fill(active_hover)
            } else {
                p.danger_fill(false).alpha(0.45)
            };
            let fg = if enabled {
                p.text_on_accent
            } else {
                p.text_on_accent.alpha(0.75)
            };
            (fill, fg)
        }
        PillButtonRole::Secondary => (
            if active_hover {
                p.selected_inactive
            } else {
                p.hover
            },
            if enabled { p.text } else { p.text_dim },
        ),
    };
    frame.rect_clipped(rect, RADIUS_ROW, fill, clip);
    let lw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), label);
    let tx = (rect.x + (rect.w - lw) / 2.0).round();
    ui_text_small(frame, app, tx, rect, label, text_color, clip);
}

/// 绘制选项开关（`Aa`、`ab`、`.*` 等）的底色：打开时用淡强调色，悬停时再叠加一层浅色（圆角矩形）。
pub(in crate::view) fn draw_toggle(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    clip: Rect,
    hovered: bool,
    on: bool,
) {
    if on {
        frame.rect_clipped(rect, RADIUS_ROW, p.selected, clip);
    }
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
}

/// 绘制查找选项的三个开关：区分大小写 `Aa`、全字匹配 `ab`、正则 `.*`。
pub(in crate::view) fn draw_search_options(
    app: &App,
    frame: &mut Frame<'_>,
    toggles: [(Rect, bool, bool); 3],
    clip: Rect,
) {
    let p = &*app.theme_state.palette;
    for (i, (rect, on, hovered)) in toggles.into_iter().enumerate() {
        draw_toggle(frame, p, rect, clip, hovered, on);
        let color = if on { p.accent } else { p.text_muted };
        let (cx, cy) = center(rect);
        match i {
            0 => {
                let w = frame.measure(Font::ui(app.theme_state.fonts.ui_small), "Aa");
                ui_text_small(frame, app, cx - w / 2.0, rect, "Aa", color, clip);
            }
            1 => {
                let w = frame.measure(Font::ui(app.theme_state.fonts.ui_small), "ab");
                let raised = Rect::new(rect.x, rect.y - 2.0, rect.w, rect.h);
                ui_text_small(frame, app, cx - w / 2.0, raised, "ab", color, clip);
                icons::word_bracket(frame, (cx, cy + 6.0), 13.0, color, clip);
            }
            _ => icons::regex(frame, (cx, cy), color, clip),
        }
    }
}

/// 将与 `clip` 相交后非空的矩形登记到命中列表（避免各视图重复编写裁剪 + 宽高判正样板）。
pub(in crate::view) fn push_clipped_hit<T>(
    hits: &mut Vec<(Rect, T)>,
    rect: Rect,
    clip: Rect,
    hit: T,
) {
    let hit_rect = rect.intersect(clip);
    if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
        hits.push((hit_rect, hit));
    }
}

/// 紧凑文字按钮渲染参数。
#[derive(Clone, Copy)]
pub(in crate::view) struct TextButton<'a> {
    pub(in crate::view) rect: Rect,
    pub(in crate::view) text: &'a str,
    pub(in crate::view) radius: f32,
    pub(in crate::view) bg: Option<Color>,
    pub(in crate::view) fg: Color,
}

/// 绘制带圆角背景（可选）的居中紧凑文字按钮（供「打开设置文件…」「全部恢复默认」「取消/替换」等共用），
/// 返回裁剪后非空的命中矩形。
pub(in crate::view) fn draw_text_button(
    app: &App,
    frame: &mut Frame<'_>,
    btn: TextButton<'_>,
    clip: Rect,
) -> Option<Rect> {
    let TextButton {
        rect,
        text,
        radius,
        bg,
        fg,
    } = btn;
    if let Some(fill) = bg {
        frame.rect_clipped(rect, radius, fill, clip);
    }
    let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), text);
    let tx = (rect.x + (rect.w - tw) / 2.0).round();
    ui_text_small(frame, app, tx, rect, text, fg, clip);
    let hit = rect.intersect(clip);
    (hit.w > 0.0 && hit.h > 0.0).then_some(hit)
}

/// 垂直滚动条绘制的几何与滚动状态参数（配色统一读取 `app.theme_state.palette.scrollbar` / `scrollbar_active`）。
#[derive(Clone, Copy)]
pub(in crate::view) struct ScrollbarSpec {
    pub(in crate::view) target: crate::app::geometry::ScrollbarTarget,
    pub(in crate::view) track: Rect,
    pub(in crate::view) hit_right: f32,
    pub(in crate::view) scroll: f32,
    pub(in crate::view) max_scroll: f32,
    pub(in crate::view) clip: Rect,
}

/// 绘制可交互垂直滚动条滑块并登记本帧热区（对齐 Winc `editor/scrollbar.rs` 与 `cfe7a901f`：
/// 平时自动隐藏，滚动/悬停/拖动时淡入并在 800ms 后淡出；悬停或按住拖动时随 `heat` 向内侧平滑加宽并加深颜色）。
pub(in crate::view) fn draw_scrollbar_thumb(
    app: &App,
    frame: &mut Frame<'_>,
    thumb: Rect,
    spec: ScrollbarSpec,
) {
    let ScrollbarSpec {
        target,
        track,
        hit_right,
        scroll,
        max_scroll,
        clip,
    } = spec;
    let base_color = app.theme_state.palette.scrollbar;
    let active_color = app.theme_state.palette.scrollbar_active;
    let hit = Rect::new(
        hit_right - winc_theme::SCROLLBAR_HIT,
        track.y,
        winc_theme::SCROLLBAR_HIT,
        track.h,
    );
    if !app.is_partial_frame() {
        app.runtime_caches.render_cache.scrollbars.record(crate::app::geometry::ScrollbarTrack {
            target,
            track,
            hit,
            thumb,
            max_scroll,
        });
    } else {
        app.runtime_caches
            .render_cache
            .scrollbars
            .update_thumb(target, thumb, max_scroll);
    }
    let (opacity, heat) = app.scrollbar_look(target, scroll);
    if opacity <= 0.005 {
        return;
    }
    let grow = (winc_theme::SCROLLBAR_THUMB_ACTIVE - winc_theme::SCROLLBAR_THUMB) * heat;
    let shown = Rect::new(thumb.x - grow, thumb.y, thumb.w + grow, thumb.h);
    let radius = (thumb.w + grow) * 0.5;
    let mix = |a: f32, b: f32| a + (b - a) * heat;
    let color = Color {
        r: mix(base_color.r, active_color.r),
        g: mix(base_color.g, active_color.g),
        b: mix(base_color.b, active_color.b),
        a: mix(base_color.a, active_color.a) * opacity,
    };
    frame.rect_clipped(shown, radius, color, clip);
}

/// 绘制垂直滚动条滑块（供设置正文、Agent 侧边栏、确认/日志弹窗与全局查找列表共用，支持自动隐藏、悬停加粗与拖动）。
pub(in crate::view) fn draw_thin_scrollbar(
    app: &App,
    frame: &mut Frame<'_>,
    content_h: f32,
    min_thumb: f32,
    spec: ScrollbarSpec,
) {
    if spec.max_scroll <= 0.5 || content_h <= 0.0 || spec.track.h <= 0.0 {
        return;
    }
    let thumb = crate::app::geometry::scrollbar_thumb_rect(
        spec.track,
        spec.scroll / spec.max_scroll,
        spec.track.h / content_h,
        min_thumb,
    );
    draw_scrollbar_thumb(app, frame, thumb, spec);
}

/// 统一状态圆点直径（逻辑像素，对齐 `acp-tty` TUI 中 `●` 视觉大小，供 Agent 面板、浮动预览、命令面板与关于页共用）。
pub(in crate::view) const STATUS_DOT_D: f32 = 7.0;

/// 绘制支持确定进度（`Some(ratio)`）与不确定态滑动加载（`None`）的细水平进度条
/// （统一使用主题激活色 `p.accent`，供 SSH 上传 Toast、更新下载 Toast、设置页操作行、Agent 面板与浮窗等共用）。
pub(in crate::view) fn draw_progress_bar(
    app: &App,
    frame: &mut Frame<'_>,
    p: &Palette,
    track: Rect,
    ratio: Option<f32>,
    clip: Rect,
) {
    if track.w <= 0.0 || track.h <= 0.0 {
        return;
    }
    let radius = track.h * 0.5;
    frame.rect_clipped(track, radius, p.border.alpha(0.35), clip);
    match ratio {
        Some(ratio) => {
            let ratio = ratio.clamp(0.0, 1.0);
            if ratio > 0.0 {
                let fill_w = (track.w * ratio).max(track.h).min(track.w);
                frame.rect_clipped(Rect::new(track.x, track.y, fill_w, track.h), radius, p.accent, clip);
            }
        }
        None => {
            // 对齐 CPUI 不确定进度条：1.5s 一个扫过周期，扫过段占轨道 40%。
            let position = if app.animations_enabled() {
                let elapsed = app
                    .runtime_caches
                    .render_cache
                    .activity
                    .elapsed(std::time::Instant::now())
                    .as_secs_f32();
                (elapsed / 1.5).fract()
            } else {
                0.5
            };
            let sweep = 0.4_f32;
            let start = position * (1.0 + sweep) - sweep;
            let x0 = (track.x + track.w * start.max(0.0)).max(track.x);
            let x1 = (track.x + track.w * (start + sweep).min(1.0)).min(track.right());
            // 扫描段窄于圆角直径时夹到最小可见宽度（保留 Tinc 的小轨道可读性）。
            let min_w = track.h * 2.0;
            let (x0, x1) = if x1 - x0 < min_w && track.w >= min_w {
                let shift = (min_w - (x1 - x0)) * 0.5;
                ((x0 - shift).max(track.x), (x1 + shift).min(track.right()))
            } else {
                (x0, x1)
            };
            if x1 > x0 {
                frame.rect_clipped(Rect::new(x0, track.y, x1 - x0, track.h), radius, p.accent, clip);
            }
        }
    }
}

/// 绘制紧凑锁形图标（10×11 逻辑像素，线宽 1.25px，供窗格浮动工具栏与 Agent 面板/浮窗共用）。
pub(in crate::view) fn draw_lock_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    locked: bool,
    color: Color,
    clip: Rect,
) {
    use std::f32::consts::PI;

    let cx = cx.round();
    let cy = cy.round();
    let body = Rect::new(cx - 4.0, cy - 0.5, 8.0, 5.5);
    let body_strokes = Stroke::rounded_rect(body, 1.4);
    frame.stroke(&body_strokes, 1.25, color, clip);

    if locked {
        let shackle = [
            Stroke::Line(cx - 2.2, cy - 0.5, cx - 2.2, cy - 2.5),
            Stroke::Arc(cx, cy - 2.5, 2.2, PI, 2.0 * PI),
            Stroke::Line(cx + 2.2, cy - 2.5, cx + 2.2, cy - 0.5),
        ];
        frame.stroke(&shackle, 1.25, color, clip);
    } else {
        let shackle = [
            Stroke::Line(cx - 2.2, cy - 0.5, cx - 2.2, cy - 3.0),
            Stroke::Arc(cx, cy - 3.0, 2.2, PI, 1.82 * PI),
        ];
        frame.stroke(&shackle, 1.25, color, clip);
    }
}

/// 绘制带锁定态琥珀高亮与悬停反馈的锁形图标按钮（窗格工具栏与 Agent 面板共用）。
pub(in crate::view) fn draw_lock_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    locked: bool,
    hovered: bool,
    clip: Rect,
) {
    if locked {
        let fill = p.warning.alpha(if hovered { 0.28 } else { 0.16 });
        frame.rect_clipped(rect, rect.h / 2.0, fill, clip);
    } else {
        draw_button(frame, p, rect, clip, hovered, false);
    }
    let color = if locked {
        p.warning
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    draw_lock_icon(frame, center(rect), locked, color, clip);
}

/// 绘制浮层卡片外侧的 1px 实色边框（先铺不透明 `popup_bg` 再叠 `popup_border`，避免整窗毛玻璃下透底）。
pub(in crate::view) fn draw_popup_border(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    radius: f32,
    covered: cpui_render::Covered,
) {
    let edge = rect.inset(-1.0, -1.0);
    frame.rect_except(edge, radius + 1.0, p.popup_bg.alpha(1.0), covered);
    frame.rect_except(edge, radius + 1.0, p.popup_border, covered);
}

/// 绘制卡片外侧的阴影与细边框（`rect` 内部不绘制）。
pub(in crate::view) fn draw_card_frame(frame: &mut Frame<'_>, p: &Palette, rect: Rect, radius: f32) {
    let covered = frame.covered(rect, radius);
    frame.shadow(rect, radius, 16.0, 4.0, p.shadow, Some(covered));
    draw_popup_border(frame, p, rect, radius, covered);
}

/// 绘制带外阴影、细边框与实色不透明背景的浮层/弹窗卡片底板。
pub(in crate::view) fn draw_card_surface(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    radius: f32,
    bg: Color,
) {
    draw_card_frame(frame, p, rect, radius);
    frame.rounded(rect, radius, bg.alpha(1.0));
}

/// 浮层（Toast 与窗格小网格）出现时的滑入距离（逻辑像素，对齐 Winc `NOTICE_SLIDE`）。
pub(in crate::view) const POPUP_SLIDE: f32 = 6.0;

/// 绘制与 Toast 卡片一致的浮层表面（柔和阴影 + 1px 外边框 + `p.popup_bg` 填充）。
pub(in crate::view) fn draw_popup_surface(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    radius: f32,
) {
    draw_card_surface(frame, p, rect, radius, p.popup_bg);
}

/// 浮层卡片出现/消失时的阴影外扩范围（逻辑像素，对齐 Winc `view/card.rs::CARD_SHADOW`）。
pub(crate) const CARD_SHADOW: f32 = 24.0;

/// 计算 Winc 同款三次缓出曲线下的 `(opacity, scale)`（对齐 `winc-app::animation::dialog_curve`）：
/// - 打开：整体淡入 `0 → 1`，从 `95%` 放大到 `100%`；
/// - 关闭：整体淡出 `1 → 0`，从 `100%` 微缩到 `98%`。
pub(in crate::view) fn card_dialog_curve(opening: bool, elapsed: std::time::Duration) -> (f32, f32) {
    let dur = if opening {
        crate::app::ui_state::CARD_IN
    } else {
        crate::app::ui_state::CARD_OUT
    };
    let linear = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    let t = 1.0 - (1.0 - linear).powi(3);
    if opening {
        (t, 0.95 + 0.05 * t)
    } else {
        (1.0 - t, 1.0 - 0.02 * t)
    }
}

fn card_origin_shift(frame: &Frame<'_>, rect: Rect, anchor: PopupAnchor, scale: f32) -> (i32, i32) {
    let (ox, oy) = match anchor {
        PopupAnchor::TopCenter => (rect.x + rect.w * 0.5, rect.y),
        PopupAnchor::TopRight => (rect.right(), rect.y),
        PopupAnchor::Center => (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
    };
    let k = frame.scale();
    (
        ((1.0 - scale) * (ox - rect.x - rect.w * 0.5) * k).round() as i32,
        ((1.0 - scale) * (oy - rect.y - rect.h * 0.5) * k).round() as i32,
    )
}

fn blend_card_capture(
    frame: &mut Frame<'_>,
    p: &Palette,
    (rect, shot): (Rect, &cpui_render::Capture),
    radius: f32,
    (fade, scale): (f32, f32),
) {
    let shown = Rect::new(
        rect.x + rect.w * (1.0 - scale) * 0.5,
        rect.y + rect.h * (1.0 - scale) * 0.5,
        rect.w * scale,
        rect.h * scale,
    );
    frame.with_opacity(fade, |frame| {
        draw_card_frame(frame, p, shown, radius * scale);
    });
    frame.blend(shot, radius, fade, scale);
}

/// 以 Winc 同款整张卡片图层快照方式绘制浮层卡片（对齐 `winc-app::view::card::draw_moving_card`）：
/// - 淡入途中捕获下方背景（含阴影）与卡片快照，按 `anchor` 锚点整卡缩放淡入；
/// - 淡入结束后释放背景缓冲并持续更新末帧快照，供关闭时由 [`draw_card_ghost`] 播放淡出。
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn draw_card_fx<R>(
    frame: &mut Frame<'_>,
    p: &Palette,
    card: Rect,
    radius: f32,
    anchor: PopupAnchor,
    animations: bool,
    motion: &mut crate::app::ui_state::CardMotion,
    draw: impl FnOnce(&mut Frame<'_>) -> R,
) -> R {
    let elapsed = motion.entered.elapsed();
    let opening = animations && elapsed < crate::app::ui_state::CARD_IN;
    let mut shot = motion.shot.take().map(|(_, s)| s).unwrap_or_default();
    if opening {
        let mut base = motion.base.take().unwrap_or_default();
        let curve = card_dialog_curve(true, elapsed);
        let shift = card_origin_shift(frame, card, anchor, curve.1);
        let k = frame.scale();
        let all = frame.bounds();
        let clip = (
            0,
            0,
            (all.right() * k).ceil() as i32,
            (all.bottom() * k).ceil() as i32,
        );
        let mut result = None;
        frame.shifted(shift, clip, |frame| {
            frame.capture_into(card.inset(-CARD_SHADOW, -CARD_SHADOW), &mut base);
            result = Some(draw(frame));
            frame.capture_into(card, &mut shot);
            frame.restore(&base, Color::hex(0).alpha(0.0));
            blend_card_capture(frame, p, (card, &shot), radius, curve);
        });
        motion.base = Some(base);
        let at = Rect::new(
            card.x + shift.0 as f32 / k,
            card.y + shift.1 as f32 / k,
            card.w,
            card.h,
        );
        motion.shot = Some((at, shot));
        result.expect("draw_card_fx closure always runs")
    } else {
        motion.base = None;
        let result = draw(frame);
        if animations {
            frame.capture_into(card, &mut shot);
            motion.shot = Some((card, shot));
        } else {
            motion.shot = None;
        }
        result
    }
}

/// 关闭后播放 Winc 同款整卡淡出 + 微缩鬼影，动画结束后自动释放快照。
pub(in crate::view) fn draw_card_ghost(
    frame: &mut Frame<'_>,
    p: &Palette,
    radius: f32,
    animations: bool,
    ghost: &mut Option<crate::app::ui_state::CardGhost>,
) {
    let Some(g) = ghost.as_ref() else {
        return;
    };
    let elapsed = g.leaving_at.elapsed();
    if !animations || elapsed >= crate::app::ui_state::CARD_OUT {
        *ghost = None;
        return;
    }
    if g.shot.covers(g.rect, frame.scale()) {
        let curve = card_dialog_curve(false, elapsed);
        blend_card_capture(frame, p, (g.rect, &g.shot), radius, curve);
    }
}

/// 浮层卡片贴靠锚点的缩放展开基准边/角（对齐 Winc `040669871`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum PopupAnchor {
    /// 贴着上方触发栏/标题栏向下展开（全局查找、Agent 浮窗）。
    TopCenter,
    /// 贴着右上角向内展开（右上角 Toast 与上传进度条）。
    TopRight,
    /// 从中心微幅放大展开（居中确认/更新日志浮层）。
    Center,
}

/// 计算浮层出现时的 `(opacity, scale)`（`0.95 → 1.0` 三次缓出缩放 + 二次缓出淡入）。
pub(in crate::view) fn popup_enter_scale(
    elapsed: std::time::Duration,
    animations: bool,
) -> (f32, f32) {
    let dur = crate::app::agent_panel::POPUP_IN;
    if !animations || elapsed >= dur {
        return (1.0, 1.0);
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    let away = (1.0 - t).powi(3);
    let opacity = 1.0 - (1.0 - t).powi(2);
    let scale = 1.0 - 0.05 * away;
    (opacity, scale)
}

/// 按 `anchor` 锚点将浮层外框矩形 `rect` 缩放 `scale`（保证贴靠触发边/角不漂移）。
pub(in crate::view) fn popup_scale_rect(rect: Rect, anchor: PopupAnchor, scale: f32) -> Rect {
    if (scale - 1.0).abs() <= 0.001 {
        return rect;
    }
    let w = (rect.w * scale).round();
    let h = (rect.h * scale).round();
    let (x, y) = match anchor {
        PopupAnchor::TopCenter => (rect.x + (rect.w - w) * 0.5, rect.y),
        PopupAnchor::TopRight => (rect.right() - w, rect.y),
        PopupAnchor::Center => (rect.x + (rect.w - w) * 0.5, rect.y + (rect.h - h) * 0.5),
    };
    Rect::new(x.round(), y.round(), w, h)
}

/// 计算与 Winc Toast 一致的出现动效 `(opacity, dy)`：三次缓出滑入 `6px` + 二次缓出淡入。
pub(in crate::view) fn popup_enter_motion(
    elapsed: std::time::Duration,
    animations: bool,
    slide_down: bool,
) -> (f32, f32) {
    let dur = crate::app::agent_panel::POPUP_IN;
    if !animations || elapsed >= dur {
        return (1.0, 0.0);
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    let away = (1.0 - t).powi(3);
    let opacity = 1.0 - (1.0 - t).powi(2);
    let dy = if slide_down {
        -POPUP_SLIDE * away
    } else {
        POPUP_SLIDE * away
    };
    (opacity, dy)
}

/// 计算与 Winc Toast 一致的收起淡出不透明度（原地淡出）。
pub(in crate::view) fn popup_leave_opacity(
    elapsed: std::time::Duration,
    animations: bool,
) -> f32 {
    let dur = crate::app::agent_panel::POPUP_OUT;
    if !animations || elapsed >= dur {
        return 0.0;
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    1.0 - t * t
}

/// 统一计算浮层/浮动工具栏当前帧的 `(opacity, dy)`（供预览浮窗、Toast 与窗格浮动工具栏共用）：
/// - 正在离开时按 [`popup_leave_opacity`] 原地淡出（`<= 0.01` 返回 `None`）；
/// - 正在进入时按 [`popup_enter_motion`] 滑入并淡入；
/// - 其余常驻态返回 `Some((1.0, 0.0))`。
pub(in crate::view) fn popup_frame_motion(
    entered: Option<std::time::Instant>,
    leaving: Option<std::time::Instant>,
    animations: bool,
    slide_down: bool,
) -> Option<(f32, f32)> {
    if let Some(at) = leaving {
        let op = popup_leave_opacity(at.elapsed(), animations);
        (op > 0.01).then_some((op, 0.0))
    } else if let Some(at) = entered {
        Some(popup_enter_motion(at.elapsed(), animations, slide_down))
    } else {
        Some((1.0, 0.0))
    }
}

/// 绘制输入框的外框（对齐 `winc-app/src/view.rs::field_box`）。
pub(in crate::view) fn field_box(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    base: Color,
    focused: bool,
    error: bool,
) {
    let p = &*app.theme_state.palette;
    let ring = if error {
        Some(p.error)
    } else if focused {
        Some(p.accent)
    } else {
        None
    };
    match ring {
        Some(color) => {
            let scale = frame.scale();
            let snap = |v: f32| (v * scale).round() / scale;
            let (x, y) = (snap(rect.x), snap(rect.y));
            let inner = Rect::new(x, y, snap(rect.right()) - x, snap(rect.bottom()) - y);
            let ring = scale.round().max(1.0) / scale;
            frame.rounded(inner.inset(-ring, -ring), RADIUS_ROW + ring, color);
            frame.rounded(inner, RADIUS_ROW, p.editor_bg);
        }
        None => frame.rounded(rect, RADIUS_ROW, over(base, p.hover)),
    }
}

/// 顶栏胶囊标签轨道的底色：与设置页分段控件一致，在窗口 `frame_bg` 上叠加 `p.hover`。
pub(in crate::view) fn tab_track_bg(p: &Palette) -> Color {
    over(p.frame_bg, p.hover)
}

/// 单个胶囊标签在当前激活/悬停状态下的实际不透明表面色（用于未读角标镂空描边无缝贴合底色）。
pub(in crate::view) fn tab_surface_bg(p: &Palette, active: bool, hovered: bool) -> Color {
    let track = tab_track_bg(p);
    if active {
        segment_colors(p, track).0
    } else if hovered {
        over(track, p.hover)
    } else {
        track
    }
}

/// 绘制与激活标签一致的实色凸起卡片底板（0.5px 细边 + `segment_colors` 实色填充），供标签与窗格浮动工具栏共用。
pub(in crate::view) fn draw_raised_surface(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    radius: f32,
    clip: Rect,
) {
    let (raised, edge) = segment_colors(p, tab_track_bg(p));
    frame.within(clip, |frame| {
        frame.bordered_rect(rect, cpui_render::Corners::all(radius), 0.5, edge, raised);
    });
}

/// 顶部标签页的圆角半径（与终端窗格 `RADIUS_ISLAND` 保持一致，外层标签轨道按 `+ TRACK_PAD` 同心放大）。
pub(in crate::view) const TAB_CORNER_RADIUS: f32 = RADIUS_ISLAND;

/// 按外部会话环境名（如 `"SSH"`、`"Docker"`、`"Herdr"`）的稳定 FNV-1a 哈希
/// 从 `Palette.badges` 的彩色色槽中确定性选出柔和标签背景染色。
pub(in crate::view) fn session_env_tint_index(env_name: &str, chromatic_slots: usize) -> usize {
    let mut h: u32 = 0x811c_9dc5;
    for b in env_name.bytes() {
        h ^= u32::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0100_0193);
    }
    (h as usize) % chromatic_slots.max(1)
}

/// 返回外部会话或提权环境对应的基础色：`"Root"` 固定使用主题危险色 `p.error`，
/// 其余环境按 FNV-1a 哈希取 `Palette.badges` 前 9 个彩色槽位。
pub(in crate::view) fn session_env_base_color(p: &Palette, env_name: &str) -> Color {
    if env_name.eq_ignore_ascii_case("Root") {
        return p.error;
    }
    // 跳过最后一个中性灰槽位，使所有外部会话都能获得与本地普通标签有明显区分度的彩色染色。
    let chromatic_slots = p.badges.len().saturating_sub(1).max(1);
    let idx = session_env_tint_index(env_name, chromatic_slots);
    p.badges[idx].0
}

/// 返回外部会话环境对应的柔和标签背景色（激活态 0.25、非激活态 0.15，深浅主题统一）。
pub(in crate::view) fn session_env_tab_tint(p: &Palette, env_name: &str, active: bool) -> Color {
    let base = session_env_base_color(p, env_name);
    let alpha = if active { 0.25 } else { 0.15 };
    base.alpha(alpha)
}

/// 返回外部会话环境对应的窗格 1px 圆角细边框颜色（激活窗格 0.55、非激活 0.30，深浅主题统一）。
pub(in crate::view) fn session_env_pane_border(
    p: &Palette,
    env_name: &str,
    active_pane: bool,
) -> Color {
    let base = session_env_base_color(p, env_name);
    let alpha = if active_pane { 0.55 } else { 0.30 };
    base.alpha(alpha)
}

/// 分段标签的底：激活项在轨道内凸起成带 0.5px 细边的高亮卡片（圆角与外层轨道同心，
/// 配色与描边厚度对齐设置页 `controls::segment_track`），悬停项叠柔和同心圆角高亮。
pub(in crate::view) fn draw_tab_fill(
    frame: &mut Frame<'_>,
    p: &Palette,
    tab: Rect,
    active: bool,
    hovered: bool,
    clip: Rect,
) {
    let radius = TAB_CORNER_RADIUS;
    if active {
        draw_raised_surface(frame, p, tab, radius, clip);
    } else if hovered {
        frame.rect_clipped(tab, radius, p.hover, clip);
    }
}

/// 标签的关闭按钮：固定在胶囊标签右端，16×16 圆形悬停底。
pub(in crate::view) fn tab_close(tab: Rect) -> Rect {
    let y = tab.y + (tab.h - 16.0) / 2.0;
    Rect::new(tab.right() - 7.0 - 16.0, y, 16.0, 16.0)
}

/// 绘制关闭按钮；`on` 为真（鼠标在按钮上）时垫一个圆底。
pub(in crate::view) fn draw_tab_close(
    frame: &mut Frame<'_>,
    p: &Palette,
    close: Rect,
    on: bool,
    clip: Rect,
) {
    if on {
        frame.rect_clipped(close, close.h / 2.0, p.hover, clip);
    }
    let color = if on { p.text_muted } else { p.text_dim };
    icons::close(frame, center(close), 6.5, color, clip);
}

/// 返回 `fg` 叠在不透明的 `bg` 上得到的颜色，结果不透明。
pub(in crate::view) fn over(bg: Color, fg: Color) -> Color {
    let mix = |b: f32, f: f32| b + (f - b) * fg.a;
    Color {
        r: mix(bg.r, fg.r),
        g: mix(bg.g, fg.g),
        b: mix(bg.b, fg.b),
        a: 1.0,
    }
}

/// 分段控件里凸起那一段的底色和细边（与 Winc `view/workspace/panel.rs::segment_colors` 一致）。
pub(in crate::view) fn segment_colors(p: &Palette, track: Color) -> (Color, Color) {
    const SEGMENT_LIGHT: f32 = 0.7;
    let white = Color::hex(0xFFFFFF);
    if p.dark {
        let raised = over(track, white.alpha(0.09));
        (raised, over(track, white.alpha(0.14)))
    } else {
        let raised = over(p.editor_bg, white.alpha(SEGMENT_LIGHT));
        (raised, over(track, Color::hex(0x000000).alpha(0.08)))
    }
}

/// 文本测量与截断缓存容量上限（超出后整表清空重建，保证 O(1) 有界内存）。
const MAX_TEXT_FIT_CACHE: usize = 256;

/// 顶栏与侧边栏高频文本测量与截断结果缓存（字号/缩放变更时清空）。
#[derive(Default)]
pub(crate) struct TextLayoutCache {
    measure_cache: HashMap<u64, (u32, String, f32)>,
    fit_cache: HashMap<u64, (u32, i32, bool, String, String)>,
}

impl TextLayoutCache {
    /// 清空全部缓存条目（字体、字号或屏幕缩放变化时调用）。
    pub(crate) fn clear(&mut self) {
        self.measure_cache.clear();
        self.fit_cache.clear();
    }

    /// 清空并收缩哈希表容量（窗口隐藏、最小化或完全遮挡时回收堆内存）。
    pub(crate) fn release(&mut self) {
        self.measure_cache.clear();
        self.measure_cache.shrink_to_fit();
        self.fit_cache.clear();
        self.fit_cache.shrink_to_fit();
    }

    fn quantize_max(max: f32) -> i32 {
        (max * 4.0).round() as i32
    }

    fn hash_measure(bits: u32, text: &str) -> u64 {
        let mut h = DefaultHasher::new();
        bits.hash(&mut h);
        text.hash(&mut h);
        h.finish()
    }

    fn hash_fit(bits: u32, q_max: i32, middle: bool, text: &str) -> u64 {
        let mut h = DefaultHasher::new();
        bits.hash(&mut h);
        q_max.hash(&mut h);
        middle.hash(&mut h);
        text.hash(&mut h);
        h.finish()
    }

    pub(crate) fn measure_with(&mut self, size: f32, text: &str, measure: impl FnOnce() -> f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let bits = size.to_bits();
        let key = Self::hash_measure(bits, text);
        if let Some((k_bits, k_text, w)) = self.measure_cache.get(&key)
            && *k_bits == bits
            && k_text == text
        {
            return *w;
        }
        let w = measure();
        if self.measure_cache.len() >= MAX_TEXT_FIT_CACHE && !self.measure_cache.contains_key(&key) {
            self.measure_cache.clear();
        }
        self.measure_cache.insert(key, (bits, text.to_owned(), w));
        w
    }

    pub(crate) fn fit_with<'a>(
        &mut self,
        size: f32,
        max: f32,
        middle: bool,
        text: &'a str,
        compute: impl FnOnce() -> Cow<'a, str>,
    ) -> Cow<'a, str> {
        if text.is_empty() {
            return Cow::Borrowed(text);
        }
        let bits = size.to_bits();
        let q_max = Self::quantize_max(max);
        let key = Self::hash_fit(bits, q_max, middle, text);
        if let Some((k_bits, k_max, k_mid, k_text, v)) = self.fit_cache.get(&key)
            && *k_bits == bits
            && *k_max == q_max
            && *k_mid == middle
            && k_text == text
        {
            return Cow::Owned(v.clone());
        }
        let out = compute();
        if self.fit_cache.len() >= MAX_TEXT_FIT_CACHE && !self.fit_cache.contains_key(&key) {
            self.fit_cache.clear();
        }
        self.fit_cache.insert(
            key,
            (bits, q_max, middle, text.to_owned(), out.as_ref().to_owned()),
        );
        out
    }

    /// 命中/计算截断结果并直接返回缓存内的 `&str`（不 clone `String`，避免逐帧分配）。
    ///
    /// 调用方持有返回切片期间，不得再次借用同一个 `TextLayoutCache`（`RefCell` 运行时借用）；
    /// 适合在 `ui_text` 等不触碰缓存的立即绘制调用中使用。
    pub(crate) fn fit_cached<'a>(
        &'a mut self,
        frame: &mut Frame<'_>,
        size: f32,
        max: f32,
        middle: bool,
        text: &str,
    ) -> &'a str {
        self.fit_cached_impl(size, max, middle, text, || {
            let out = if middle {
                ellipsize(frame, text, size, max)
            } else {
                truncate_end(frame, text, size, max)
            };
            out.into_owned()
        })
    }

    /// [`Self::fit_cached`] 的纯缓存实现（`compute` 可注入，便于单测缓存命中不重复计算）。
    fn fit_cached_impl<'a>(
        &'a mut self,
        size: f32,
        max: f32,
        middle: bool,
        text: &str,
        compute: impl FnOnce() -> String,
    ) -> &'a str {
        if text.is_empty() {
            return "";
        }
        let bits = size.to_bits();
        let q_max = Self::quantize_max(max);
        let key = Self::hash_fit(bits, q_max, middle, text);
        let hit = self.fit_cache.get(&key).is_some_and(
            |(k_bits, k_max, k_mid, k_text, _)| {
                *k_bits == bits && *k_max == q_max && *k_mid == middle && k_text == text
            },
        );
        if !hit {
            let out = compute();
            if self.fit_cache.len() >= MAX_TEXT_FIT_CACHE && !self.fit_cache.contains_key(&key) {
                self.fit_cache.clear();
            }
            self.fit_cache.insert(
                key,
                (bits, q_max, middle, text.to_owned(), out),
            );
        }
        self.fit_cache.get(&key).map_or("", |entry| entry.4.as_str())
    }
}

/// 缓存测量界面字体宽度（相同字号与文案复用结果，避免每帧 `harfrust` 整形）。
pub(in crate::view) fn measure_cached(
    app: &App,
    frame: &mut Frame<'_>,
    size: f32,
    text: &str,
) -> f32 {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .measure_with(size, text, || frame.measure(Font::ui(size), text))
}

/// 缓存版末尾截断：超出 `max` 时截断末尾并接「…」。
pub(in crate::view) fn truncate_end_cached<'a>(
    app: &App,
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .fit_with(size, max, false, text, || truncate_end(frame, text, size, max))
}

/// 缓存版中间省略：超出 `max` 时从中间省略并保留首尾。
pub(in crate::view) fn ellipsize_cached<'a>(
    app: &App,
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    app.runtime_caches.render_cache.text_cache
        .borrow_mut()
        .fit_with(size, max, true, text, || ellipsize(frame, text, size, max))
}

/// 把字号为 `size` 的界面文本截短到 `max`（逻辑像素）以内，超出时从末尾截断并接上「…」。
pub(in crate::view) fn truncate_end<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    fit(frame, text, size, max, false)
}

/// 把字号为 `size` 的界面文本截短到 `max`（逻辑像素）以内，超出时从中间截断。
pub(in crate::view) fn ellipsize<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
) -> Cow<'a, str> {
    fit(frame, text, size, max, true)
}

fn fit<'a>(
    frame: &mut Frame<'_>,
    text: &'a str,
    size: f32,
    max: f32,
    middle: bool,
) -> Cow<'a, str> {
    let font = Font::ui(size);
    if text.is_empty() || frame.measure(font, text) <= max {
        return Cow::Borrowed(text);
    }
    let offsets: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let n = offsets.len();
    let limit = if middle { n.saturating_sub(1) } else { n };
    let byte = |i: usize| offsets.get(i).copied().unwrap_or(text.len());
    let mut buf = String::with_capacity(text.len().min(128) + 3);
    let build = |keep: usize, buf: &mut String| {
        buf.clear();
        let (head, tail) = if middle {
            (keep - keep / 2, keep / 2)
        } else {
            (keep, 0)
        };
        buf.push_str(text[..byte(head)].trim_end());
        buf.push('…');
        buf.push_str(&text[byte(n - tail)..]);
    };

    let (mut lo, mut hi) = (0usize, limit);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        build(mid, &mut buf);
        if frame.measure(font, &buf) <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    build(lo, &mut buf);
    Cow::Owned(buf)
}

/// 绘制横向渐隐：从 `rect` 一端的 `color` 渐变到另一端的透明。
pub(in crate::view) fn fade(frame: &mut Frame<'_>, rect: Rect, color: Color, opaque_left: bool) {
    let steps = rect.w.round().max(1.0) as usize;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let a = if opaque_left { 1.0 - t } else { t };
        let strip = Rect::new(rect.x + i as f32, rect.y, 1.0, rect.h);
        frame.rect(strip, color.alpha(color.a * a * a));
    }
}

/// 在 `x0..x1`（逻辑像素）、上沿为 `y` 处绘制波浪下划线（与 Winc `draw_curly_underline` 一致）。
pub(in crate::view) fn draw_curly_underline(
    frame: &mut Frame<'_>,
    (x0, x1): (f32, f32),
    y: f32,
    color: Color,
    clip: Rect,
) {
    const TEXT_LINE_WIDTH: f32 = 1.0;
    const CURLY_STEP: f32 = 2.0;
    let start = x0.max(clip.x);
    let end = x1.min(clip.right());
    let first = x0 + ((start - x0) / CURLY_STEP).floor() * CURLY_STEP;
    let wave: Vec<Stroke> = (0..)
        .map(|i| first + i as f32 * CURLY_STEP)
        .take_while(|&x| x < end)
        .map(|x| {
            let up = ((x - x0) / CURLY_STEP).round() as i64 % 2 == 0;
            let (a, b) = if up {
                (y + 1.5, y - 0.5)
            } else {
                (y - 0.5, y + 1.5)
            };
            Stroke::Line(x, a, (x + CURLY_STEP).min(x1), b)
        })
        .collect();
    frame.stroke(&wave, TEXT_LINE_WIDTH, color, clip);
}

#[cfg(test)]
mod tests {
    use super::{MAX_TEXT_FIT_CACHE, TextLayoutCache};
    use std::borrow::Cow;

    #[test]
    fn text_layout_cache_hits_evicts_at_capacity_and_clears() {
        let mut cache = TextLayoutCache::default();
        let mut measure_calls = 0usize;
        let w1 = cache.measure_with(13.0, "tab-title", || {
            measure_calls += 1;
            42.5
        });
        let w2 = cache.measure_with(13.0, "tab-title", || {
            measure_calls += 1;
            99.0
        });
        assert_eq!(w1, 42.5);
        assert_eq!(w2, 42.5);
        assert_eq!(measure_calls, 1);

        let mut fit_calls = 0usize;
        let f1 = cache.fit_with(13.0, 80.2, false, "very-long-tab-name", || {
            fit_calls += 1;
            Cow::Owned("very-lon…".to_owned())
        });
        let f2 = cache.fit_with(13.0, 80.24, false, "very-long-tab-name", || {
            fit_calls += 1;
            Cow::Owned("other".to_owned())
        });
        assert_eq!(f1, "very-lon…");
        assert_eq!(f2, "very-lon…");
        assert_eq!(fit_calls, 1);

        // 加上先前的 "tab-title" 共占满 MAX_TEXT_FIT_CACHE，再插入新键触发清空重建，保持有界容量。
        for i in 0..(MAX_TEXT_FIT_CACHE - 1) {
            let key = format!("k-{i}");
            let _ = cache.measure_with(13.0, &key, || i as f32);
        }
        assert_eq!(cache.measure_cache.len(), MAX_TEXT_FIT_CACHE);
        let _ = cache.measure_with(13.0, "overflow-key", || 1.0);
        assert_eq!(cache.measure_cache.len(), 1);

        cache.clear();
        assert!(cache.measure_cache.is_empty());
        assert!(cache.fit_cache.is_empty());
    }

    #[test]
    fn fit_cached_returns_borrowed_cache_without_recomputing_or_cloning() {
        let mut cache = TextLayoutCache::default();
        let mut compute_calls = 0usize;
        let first = cache.fit_cached_impl(13.0, 80.2, false, "long name", || {
            compute_calls += 1;
            "long…".to_owned()
        });
        assert_eq!(first, "long…");
        let second = cache.fit_cached_impl(13.0, 80.24, false, "long name", || {
            compute_calls += 1;
            "changed".to_owned()
        });
        assert_eq!(second, "long…");
        assert_eq!(compute_calls, 1);
        // 空文案不进入缓存、直接借用静态空串。
        let empty = cache.fit_cached_impl(13.0, 80.0, false, "", || {
            compute_calls += 1;
            "unused".to_owned()
        });
        assert!(empty.is_empty());
        assert_eq!(compute_calls, 1);
    }

    #[test]
    fn session_env_tint_hash_is_deterministic_and_separates_core_envs() {
        let ssh = super::session_env_tint_index("SSH", 9);
        let docker = super::session_env_tint_index("Docker", 9);
        let herdr = super::session_env_tint_index("Herdr", 9);
        assert_eq!(ssh, super::session_env_tint_index("ssh", 9));
        assert_eq!(docker, super::session_env_tint_index("DOCKER", 9));
        assert_eq!(herdr, super::session_env_tint_index("herdr", 9));
        assert_ne!(ssh, docker);
        assert_ne!(ssh, herdr);
        assert_ne!(docker, herdr);
    }

    #[test]
    fn session_env_tab_and_pane_border_share_base_and_scale_alpha() {
        let themes = crate::theme::Themes::built_in();
        let dark = &themes.list(true)[0].palette;
        let light = &themes.list(false)[0].palette;
        for env in ["SSH", "Docker", "Herdr", "Root"] {
            for p in [dark, light] {
                let tab_on = super::session_env_tab_tint(p, env, true);
                let tab_off = super::session_env_tab_tint(p, env, false);
                let border_on = super::session_env_pane_border(p, env, true);
                let border_off = super::session_env_pane_border(p, env, false);
                assert_eq!((tab_on.r, tab_on.g, tab_on.b), (border_on.r, border_on.g, border_on.b));
                assert_eq!((tab_off.r, tab_off.g, tab_off.b), (border_off.r, border_off.g, border_off.b));
                if env == "Root" {
                    assert_eq!((tab_on.r, tab_on.g, tab_on.b), (p.error.r, p.error.g, p.error.b));
                }
                assert!((tab_on.a - 0.25).abs() < 1e-6);
                assert!((tab_off.a - 0.15).abs() < 1e-6);
                assert!((border_on.a - 0.55).abs() < 1e-6);
                assert!((border_off.a - 0.30).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn damage_rect_in_logical_expands_physical_clip_conservatively() {
        use cpui_render::{PixelRect, Rect};
        let dirty = PixelRect {
            x: 100,
            y: 50,
            width: 200,
            height: 100,
        };
        assert_eq!(
            super::damage_rect_in_logical(dirty, 2.0),
            Rect::new(48.0, 23.0, 104.0, 54.0)
        );
        assert_eq!(
            super::damage_rect_in_logical(
                PixelRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 10,
                },
                2.0,
            ),
            Rect::new(0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn window_border_rects_skip_interior_and_cover_edges_and_corners() {
        use cpui_render::Rect;
        let full = Rect::new(0.0, 0.0, 1000.0, 700.0);
        let hits = |r: Rect, probe: Rect| {
            let i = r.intersect(probe);
            i.w > 0.0 && i.h > 0.0
        };

        let (edges, corners) = super::window_border_rects(full, 12.0);
        let corners = corners.expect("rounded corners produce corner rects");

        // 窗体内部局部脏区（如光标闪烁或单行 PTY）不触碰边或圆角。
        let interior = Rect::new(40.0, 80.0, 120.0, 20.0);
        assert!(!edges.iter().any(|&r| hits(r, interior)));
        assert!(!corners.iter().any(|&r| hits(r, interior)));

        // 顶栏局部脏区命中顶边与顶部圆角。
        let header = Rect::new(0.0, 0.0, 1000.0, 46.0);
        assert!(edges.iter().any(|&r| hits(r, header)));
        assert!(hits(corners[0], header) && hits(corners[1], header));

        // 靠近右下角内侧的脏区：圆角模式命中右下角块，直角模式不命中边条。
        let near_br = Rect::new(988.0, 688.0, 6.0, 6.0);
        assert!(hits(corners[3], near_br));
        let (sq_edges, sq_corners) = super::window_border_rects(full, 0.0);
        assert!(sq_corners.is_none());
        assert!(!sq_edges.iter().any(|&r| hits(r, near_br)));
    }
}
