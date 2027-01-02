//! 通用界面控件原语（按钮、开关、查找选项、滚动条、进度条、锁形按钮与输入框外框）。

use cpui_render::{Color, Font, Frame, Rect, Stroke};

use crate::app::App;
use crate::icons;
use crate::theme::*;

use super::{center, over, segment_colors, tab_track_bg, ui_text_small};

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

/// 统一状态圆点直径（逻辑像素，供 Agent 面板、浮动预览、命令面板与关于页共用）。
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
