//! 浮层卡片表面、边框、阴影快照进出场动效与滑入/缩放曲线。

use cpui_render::{Color, Frame, Rect};

use crate::theme::Palette;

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
