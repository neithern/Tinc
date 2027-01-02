//! 窗口外框边框/底色、胶囊标签底色、会话环境染色与色彩混合工具。

use cpui_render::{Color, Frame, Rect};

use crate::app::App;
use crate::icons;
use crate::theme::*;

use super::{center, draw_raised_surface};

/// 计算窗口外缘 1px 边框（含抗锯齿留白 `edge = 2.0`）与圆角区域的脏区测试矩形。
#[cfg(any(test, not(target_os = "macos")))]
pub(in crate::view) fn window_border_rects(full: Rect, clip_radius: f32) -> ([Rect; 4], Option<[Rect; 4]>) {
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
pub(in crate::view) fn draw_window_border(app: &App, frame: &mut Frame<'_>, full: Rect, clip_radius: f32) {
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
pub(in crate::view) fn draw_window_chrome_bg(app: &App, frame: &mut Frame<'_>, full: Rect) {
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
