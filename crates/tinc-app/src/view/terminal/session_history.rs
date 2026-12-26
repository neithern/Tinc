//! Agent 终端右侧会话历史跳转细竖条与单条工具提示预览（复用 `view::tooltip::draw_card_left_of`）。

use cpui_render::{Frame, Rect};
use winc_pty::protocol::Modes;

use crate::app::agent_panel::POPUP_IN;
use crate::app::session_history::active_turn_index;
use super::super::*;

/// 右侧细竖条热区宽度（逻辑像素）。
const RAIL_HIT_W: f32 = 14.0;
/// 普通/高亮刻度长度（逻辑像素）。
const TICK_W: f32 = 8.0;
const TICK_ACTIVE_W: f32 = 12.0;
/// 刻度厚度与竖向间距（逻辑像素）。
const TICK_H: f32 = 2.0;
const TICK_GAP: f32 = 5.0;
/// 竖条与右侧滚动条之间的安全留白（逻辑像素）。
const RAIL_RIGHT_INSET: f32 = winc_theme::SCROLLBAR_THUMB_ACTIVE + winc_theme::SCROLLBAR_INSET + 4.0;

/// 在可跳转的主屏 Agent 窗格右侧（滚动条左内侧、垂直居中）绘制会话历史细竖条。
pub(super) fn draw_session_history_rail(
    app: &mut App,
    frame: &mut Frame<'_>,
    pane_id: u16,
    card: Rect,
) {
    if !app.prefs_state.prefs.session_history {
        return;
    }
    let view = app.grid_rect_for(card);
    if card.w < 160.0 || view.h < 80.0 {
        return;
    }
    let (count, active_idx) = {
        let Some(tab) = app.pane_by_id(pane_id) else {
            return;
        };
        if tab.ended.is_some() || tab.modes.has(Modes::ALT_SCREEN) {
            return;
        }
        let turns = app.tabs_state.agent_panel.session_history.turns_for(pane_id);
        if turns.is_empty() {
            return;
        }
        (turns.len(), active_turn_index(tab, turns))
    };
    let hovered_idx = app
        .tabs_state
        .agent_panel
        .session_history
        .hover
        .and_then(|(pid, idx)| (pid == pane_id).then_some(idx));

    let pitch = TICK_H + TICK_GAP;
    let max_h = (view.h * 0.65).max(28.0);
    let max_ticks = ((max_h / pitch).floor() as usize).clamp(1, 40);
    let visible = count.min(max_ticks);
    let rail_h = (visible as f32 * pitch - TICK_GAP).max(TICK_H);
    let rail_right = (card.right() - RAIL_RIGHT_INSET).round();
    let rail_y = (view.y + (view.h - rail_h) * 0.5).round();
    let hit_rect = Rect::new(
        rail_right - RAIL_HIT_W,
        (rail_y - 6.0).max(view.y),
        RAIL_HIT_W,
        (rail_h + 12.0).min(view.h),
    );
    app.tabs_state
        .agent_panel
        .session_history
        .rail_hits
        .push(crate::app::session_history::RailHit {
            pane_id,
            hit_rect,
            ticks_y: rail_y,
            ticks_h: rail_h,
        });

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let is_hovered_rail = hovered_idx.is_some();
    let mut hovered_anchor: Option<Rect> = None;

    for slot in 0..visible {
        let is_hovered = hovered_idx.is_some_and(|h| slot_matches_turn(slot, visible, count, h));
        let is_active = active_idx.is_some_and(|a| slot_matches_turn(slot, visible, count, a));
        let (w, color) = if is_hovered {
            (TICK_ACTIVE_W, p.accent)
        } else if is_active {
            (TICK_ACTIVE_W, p.accent.alpha(if is_hovered_rail { 0.95 } else { 0.85 }))
        } else {
            (TICK_W, p.text_muted.alpha(if is_hovered_rail { 0.65 } else { 0.42 }))
        };
        let y = rail_y + slot as f32 * pitch;
        let tick = Rect::new(rail_right - w, y, w, TICK_H);
        frame.rect_clipped(tick, TICK_H * 0.5, color, card);
        if is_hovered {
            hovered_anchor = Some(Rect::new(rail_right - TICK_ACTIVE_W, y, TICK_ACTIVE_W, TICK_H));
        }
    }
    if let Some(anchor) = hovered_anchor {
        app.tabs_state.agent_panel.session_history.hovered_tick_rect = Some(anchor);
    }
}

/// 判断第 `slot` 条可见刻度是否对应第 `target` 轮（支持超长会话抽样映射，悬停与当前轮次共用）。
fn slot_matches_turn(slot: usize, visible: usize, count: usize, target: usize) -> bool {
    if visible >= count || visible <= 1 {
        slot == target
    } else {
        target * (visible - 1) / (count - 1).max(1) == slot
    }
}

/// 复用工具提示卡片样式，在当前悬停刻度左侧仅浮动展示鼠标所在那一条会话的摘要（零堆分配借用）。
pub(super) fn draw_session_history_tooltip(app: &mut App, frame: &mut Frame<'_>) {
    if app.settings.open
        || app.window_host.confirm.is_some()
        || app.window_host.popup_menu.is_some()
        || app.has_modal_search_overlay()
    {
        app.tabs_state.agent_panel.session_history.clear_hover();
        return;
    }
    let Some((pane_id, turn_idx)) = app.tabs_state.agent_panel.session_history.hover else {
        return;
    };
    let has_valid = app.tabs_state.agent_panel.session_history.hovered_tick_rect.is_some()
        && app
            .tabs_state
            .agent_panel
            .session_history
            .turns_for(pane_id)
            .get(turn_idx)
            .is_some();
    if !has_valid {
        app.tabs_state.agent_panel.session_history.clear_hover();
        return;
    }
    let anchor = app.tabs_state.agent_panel.session_history.hovered_tick_rect.unwrap();
    let opacity = if app.animations_enabled() {
        app.tabs_state
            .agent_panel
            .session_history
            .entered_at
            .map_or(1.0, |at| {
                (at.elapsed().as_secs_f32() / POPUP_IN.as_secs_f32()).clamp(0.0, 1.0)
            })
    } else {
        1.0
    };
    let summary = app
        .tabs_state
        .agent_panel
        .session_history
        .turns_for(pane_id)[turn_idx]
        .summary
        .as_str();
    tooltip::draw_card_left_of(app, frame, anchor, summary, opacity);
}
