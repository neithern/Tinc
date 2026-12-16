//! Agent 面板左侧边栏绘制（参考 Winc `view/workspace/sidebar.rs`）：
//! 全高贴左停靠在窗口左侧，使用 `p.frame_bg` 底色与 `1px` 右边线，顶部 `TOP_BAR` 右侧放置
//! 「全部 / 仅 Agent」筛选按钮与边栏开关按钮，其下直接为双行紧凑窗格列表（选目标发送模式下
//! 显示紧凑提示头，行内浮动动作以图标按钮 + 工具提示呈现）。

use crate::i18n::{is_en, is_zh_hant, tr};
use std::f32::consts::PI;

use cpui_render::{Color, Frame, Rect, Stroke};
use winc_pty::protocol::{StatusKind, StatusState};

use super::*;
use crate::app::agent_panel::{AgentPanelEntry, AgentPanelHit, PopoverAnchor};
use crate::app::{App, Drag, Focus, HEADER_HEIGHT, HeaderHit};
use crate::icons;
use crate::theme::{
    BUTTON, BUTTON_SMALL, ISLAND_MARGIN, Palette, RADIUS_BAR, RADIUS_ISLAND, SIDEBAR_HEADER,
    TOP_BAR,
};

const PAD_X: f32 = 10.0;
const ROW_H: f32 = 50.0;
const ROW_GAP: f32 = 4.0;
const PANE_GRID_W: f32 = 264.0;
const PANE_GRID_MIN_H: f32 = 100.0;
const PANE_GRID_MAX_H: f32 = 156.0;
const PANE_GRID_GAP_Y: f32 = 6.0;
const PANE_GRID_PAD: f32 = 5.0;
const PANE_GRID_GAP: f32 = 4.0;
const PANE_CELL_RADIUS: f32 = 5.0;

/// 绘制左侧 Agent 面板边栏，并更新边栏命中列表。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    app.agent_panel.hits.clear();
    app.agent_panel.sidebar_popover_anchor = None;
    let visible_w = app.agent_sidebar_visible_w();
    if visible_w <= 0.0 {
        return;
    }

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let win_h = app.window_size.1.max(0.0);
    let Some(panel) = app.agent_sidebar_card_rect() else {
        return;
    };
    let clip = panel.intersect(Rect::new(0.0, 0.0, visible_w, win_h));
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return;
    }

    app.ensure_agent_panel_entries();
    let entries = std::mem::take(&mut app.agent_panel.cached_entries);
    if !entries.is_empty() && app.agent_panel.selected >= entries.len() {
        app.agent_panel.selected = entries.len() - 1;
    }

    // 优先注册右边缘 6px 拖拽热区，确保调宽手感与 Winc 一致。
    if let Some(splitter) = app.agent_sidebar_splitter() {
        app.agent_panel.hits.push((splitter, AgentPanelHit::Resize));
    }

    let picking_target = app.agent_panel.pending_payload.is_some();
    let mut list_hits = Vec::new();
    let mut sidebar_popover_anchor: Option<PopoverAnchor> = None;

    frame.within(clip, |frame| {
        // 面板顶栏：普通模式下将「全部 / 仅 Agent」切换按钮放在边栏开关按钮左侧，避开红绿灯区域。
        if !picking_target {
            let lights_end = app.traffic_lights_right();
            let min_x = if lights_end > 0.0 {
                lights_end + crate::theme::LEFT_BUTTONS_GAP
            } else {
                PAD_X
            };
            let btn_left = app.sidebar_button_rect().x;
            let gap = crate::theme::TAB_GAP;
            let top_safe = Rect::new(
                min_x,
                ISLAND_MARGIN,
                (btn_left - gap - min_x).max(0.0),
                TOP_BAR,
            )
            .intersect(clip);
            if top_safe.w > 1.0 {
                let filter_btn = Rect::new(
                    btn_left - gap - BUTTON,
                    ISLAND_MARGIN + (TOP_BAR - BUTTON) / 2.0,
                    BUTTON,
                    BUTTON,
                );
                let hovered = app.agent_panel.hover == Some(AgentPanelHit::FilterAgents);
                let on = app.agent_panel.agents_only;
                draw_toggle(frame, p, filter_btn, top_safe, hovered, on);
                let fg = if on {
                    p.accent
                } else if hovered {
                    p.text
                } else {
                    p.text_muted
                };
                icons::sparkle(frame, center(filter_btn), fg, top_safe);
                let hit = filter_btn.intersect(top_safe);
                if hit.w > 0.0 && hit.h > 0.0 {
                    app.agent_panel
                        .hits
                        .push((hit, AgentPanelHit::FilterAgents));
                }
            }
        }

        // 仅在「选择目标发送」模式下保留紧凑提示头与关闭按钮；普通模式直接展示窗格列表。
        let list_top = if picking_target {
            let header = Rect::new(panel.x, HEADER_HEIGHT, panel.w, SIDEBAR_HEADER);
            let close = Rect::new(
                header.right() - PAD_X - BUTTON_SMALL,
                header.y + (header.h - BUTTON_SMALL) / 2.0,
                BUTTON_SMALL,
                BUTTON_SMALL,
            );
            draw_button(
                frame,
                p,
                close,
                header.intersect(clip),
                app.agent_panel.hover == Some(AgentPanelHit::Close),
                false,
            );
            icons::close(frame, center(close), 6.5, p.text_muted, header.intersect(clip));
            let hit = close.intersect(clip);
            if hit.w > 0.0 && hit.h > 0.0 {
                app.agent_panel.hits.push((hit, AgentPanelHit::Close));
            }
            let right_x = close.x - 6.0;
            let title_clip = Rect::new(
                header.x + PAD_X,
                header.y,
                (right_x - (header.x + PAD_X)).max(0.0),
                header.h,
            )
            .intersect(clip);
            ui_text(
                frame,
                app,
                header.x + PAD_X,
                header,
                tr("选择目标发送", "Select Target"),
                p.accent,
                title_clip,
            );
            frame.rect_clipped(
                Rect::new(
                    panel.x + PAD_X,
                    header.bottom() - 1.0,
                    (panel.w - PAD_X * 2.0).max(0.0),
                    1.0,
                ),
                0.0,
                p.separator,
                clip,
            );
            header.bottom() + 6.0
        } else {
            HEADER_HEIGHT
        };

        let list_rect = Rect::new(
            panel.x + 6.0,
            list_top,
            (panel.w - 12.0).max(60.0),
            (panel.bottom() - list_top - 8.0).max(40.0),
        );

        let total_h = if entries.is_empty() {
            ROW_H
        } else {
            entries.len() as f32 * ROW_H + entries.len().saturating_sub(1) as f32 * ROW_GAP
        };
        app.agent_panel.list_height = list_rect.h;
        app.agent_panel.max_scroll = (total_h - list_rect.h).max(0.0);
        app.agent_panel.scroll = app.agent_panel.scroll.clamp(0.0, app.agent_panel.max_scroll);

        // 仅当鼠标悬停在右上角窗格数角标、或来自侧栏的浮层本体的格子时，交由工具提示层展开小网格。
        let from_sidebar_popover = app
            .agent_panel
            .popover_anchor
            .is_some_and(|a| !a.from_tab_bar);
        let popover_tab = if picking_target {
            None
        } else {
            match app.agent_panel.hover {
                Some(AgentPanelHit::PaneBadge(tab_idx)) => entries
                    .iter()
                    .any(|e| e.tab_idx == tab_idx && e.pane_count >= 2)
                    .then_some(tab_idx),
                Some(AgentPanelHit::Popover(tab_idx)) if from_sidebar_popover => entries
                    .iter()
                    .any(|e| e.tab_idx == tab_idx && e.pane_count >= 2)
                    .then_some(tab_idx),
                Some(AgentPanelHit::PaneCell(pane_id) | AgentPanelHit::PaneCellApprove(pane_id))
                    if from_sidebar_popover =>
                {
                    app.tabs
                        .iter()
                        .position(|t| t.panes().any(|pane| pane.id == pane_id))
                        .filter(|&tab_idx| {
                            entries
                                .iter()
                                .any(|e| e.tab_idx == tab_idx && e.pane_count >= 2)
                        })
                }
                _ => None,
            }
        };

        // 列表正文（裁剪在 list_rect 与 clip 的交集内）。
        let list_clip = list_rect.intersect(clip);
        frame.within(list_clip, |frame| {
            if entries.is_empty() {
                let empty_row = Rect::new(list_rect.x + 4.0, list_rect.y, list_rect.w - 8.0, 32.0);
                let msg = if app.agent_panel.agents_only {
                    tr("暂无运行中的 Agent", "No running Agents")
                } else {
                    tr("暂无终端窗格", "No terminal panes")
                };
                ui_text_small(frame, app, empty_row.x, empty_row, msg, p.text_muted, list_clip);
                return;
            }
            let mut y = list_rect.y - app.agent_panel.scroll;
            for (idx, entry) in entries.iter().enumerate() {
                let row = Rect::new(list_rect.x, y, list_rect.w, ROW_H);
                if row.bottom() > list_rect.y && row.y < list_rect.bottom() {
                    let badge = draw_entry_row(
                        app,
                        frame,
                        entry,
                        idx == app.agent_panel.selected,
                        picking_target,
                        popover_tab == Some(entry.tab_idx),
                        row,
                        list_clip,
                        &mut list_hits,
                    );
                    if popover_tab == Some(entry.tab_idx)
                        && let Some(badge) = badge
                    {
                        sidebar_popover_anchor = Some(PopoverAnchor {
                            tab_idx: entry.tab_idx,
                            anchor: badge,
                            from_tab_bar: false,
                        });
                    }
                }
                y += ROW_H + ROW_GAP;
            }
        });

        // 列表右侧细滚动条。
        if app.agent_panel.max_scroll > 0.5 && total_h > 0.0 {
            let thumb_h = ((list_rect.h / total_h) * list_rect.h).clamp(24.0, list_rect.h);
            let frac = (app.agent_panel.scroll / app.agent_panel.max_scroll).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + frac * (list_rect.h - thumb_h);
            let thumb = Rect::new(panel.right() - 5.0, thumb_y, 3.0, thumb_h);
            frame.rect_clipped(thumb, 1.5, p.scrollbar, clip);
        }

    });

    app.agent_panel.sidebar_popover_anchor = sidebar_popover_anchor;
    app.agent_panel.hits.extend(list_hits);

    // 边栏主体兜底命中（阻止点击穿透到终端）。
    app.agent_panel.hits.push((clip, AgentPanelHit::Sidebar));
    app.agent_panel.cached_entries = entries;
}

#[allow(clippy::too_many_arguments)]
fn draw_entry_row(
    app: &App,
    frame: &mut Frame<'_>,
    entry: &AgentPanelEntry,
    selected: bool,
    picking_target: bool,
    popover_open: bool,
    row: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, AgentPanelHit)>,
) -> Option<Rect> {
    let p = &*app.palette;
    let row_hovered = popover_open
        || matches!(
            app.agent_panel.hover,
            Some(
                AgentPanelHit::Row(id)
                    | AgentPanelHit::SendTarget(id)
                    | AgentPanelHit::Approve(id)
            ) if id == entry.pane_id
        )
        || app.agent_panel.hover == Some(AgentPanelHit::PaneBadge(entry.tab_idx));
    let bg = if picking_target && selected {
        if app.focused && app.focus == Focus::AgentPanel {
            Some(p.selected)
        } else {
            Some(p.selected_unfocused)
        }
    } else if entry.is_active && !picking_target {
        // 普通导航态与设置页左侧栏一致使用中性灰底色；因为侧栏铺在 `frame_bg` 上，
        // 使用半透明 `p.current_file`（7%/8% 墨色）在浅/深主题下都能稳定形成与设置页相同的灰阶对比。
        Some(p.current_file)
    } else if row_hovered {
        Some(p.hover)
    } else {
        None
    };
    if let Some(fill) = bg {
        frame.rect_clipped(row, RADIUS_ISLAND, fill, clip);
    }

    // 左上角 5×5 状态小点（与顶部标签页共用绘制、TabMark 语义与配色）。
    if let Some(mark) = entry.mark {
        super::terminal::draw_status_dot(frame, row, super::terminal::mark_color(p, mark), clip);
    }

    let top_y = row.y + 4.0;
    let top_h = BUTTON_SMALL;
    let text_x = if let Some(kind) = entry.agent_kind {
        let icon_size = 14.0;
        let icon_rect = Rect::new(
            row.x + 9.0,
            top_y + (top_h - icon_size) / 2.0,
            icon_size,
            icon_size,
        );
        let icon_color = if entry.ended {
            p.text_dim
        } else if entry.is_active || row_hovered {
            p.text
        } else {
            p.text_muted
        };
        agent_icons::draw(frame, kind, icon_rect, icon_color, clip);
        row.x + 28.0
    } else {
        row.x + 10.0
    };

    // 第一行标题：多窗格标签右上角固定放置正圆窗格数角标（距上/右外边界统一 3px），作为小网格浮窗触发器。
    let mut top_right = row.right() - 8.0;
    let mut badge_rect = None;
    if !picking_target && entry.pane_count >= 2 {
        let count_text = format!("{}", entry.pane_count);
        let cw = frame.measure(Font::ui(app.fonts.ui_small), &count_text);
        let bh = 16.0;
        let bw = (cw + 8.0).ceil().max(bh);
        let badge_radius = bh / 2.0;
        let badge_x = row.right() - 3.0 - bw;
        let badge = Rect::new(badge_x, row.y + 3.0, bw, bh);
        let badge_hot =
            popover_open || app.agent_panel.hover == Some(AgentPanelHit::PaneBadge(entry.tab_idx));
        let (badge_bg, badge_fg) = match entry.badge_state {
            Some(StatusState::Blocked) => (
                p.warning.alpha(if badge_hot { 0.24 } else { 0.16 }),
                p.warning,
            ),
            Some(StatusState::Error) => (
                p.error.alpha(if badge_hot { 0.24 } else { 0.16 }),
                p.error,
            ),
            Some(StatusState::Working) => (
                p.accent.alpha(if badge_hot { 0.22 } else { 0.14 }),
                p.accent,
            ),
            _ if badge_hot => (p.accent.alpha(0.16), p.accent),
            _ => (p.hover, p.text_muted),
        };
        frame.rect_clipped(badge, badge_radius, badge_bg, clip);
        let count_x = badge.x + ((badge.w - cw) / 2.0).round();
        caps_label(
            frame,
            app,
            app.fonts.ui_small,
            (count_x, badge),
            &count_text,
            badge_fg,
            clip,
        );
        let hit_rect = badge.intersect(clip);
        if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
            hits.push((hit_rect, AgentPanelHit::PaneBadge(entry.tab_idx)));
        }
        badge_rect = Some(badge);
        top_right = badge.x - 4.0;
    }
    if entry.locked {
        draw_lock_icon(
            frame,
            (top_right - 6.0, top_y + top_h / 2.0),
            true,
            p.warning,
            clip,
        );
        top_right -= 16.0;
    }

    let top_w = (top_right - text_x - 2.0).max(24.0);
    let top_row = Rect::new(text_x, top_y, top_w, top_h);
    let shown_heading = truncate_end(frame, &entry.heading, app.fonts.ui, top_row.w);
    ui_text(
        frame,
        app,
        text_x,
        top_row,
        &shown_heading,
        if entry.ended { p.text_dim } else { p.text },
        top_row.intersect(clip),
    );

    // 第二行右侧紧凑操作按钮（一键发送 / 一键允许），固定在右下角避免与右上角窗格数冲突。
    let mut sub_right = row.right() - 8.0;
    let action_btn = Rect::new(
        row.right() - 3.0 - BUTTON_SMALL,
        row.bottom() - 3.0 - BUTTON_SMALL,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    if picking_target {
        draw_row_action_btn(
            app,
            frame,
            action_btn,
            AgentPanelHit::SendTarget(entry.pane_id),
            0.16,
            clip,
            hits,
            icons::external,
        );
        sub_right = action_btn.x - 4.0;
    } else if !entry.ended
        && entry.state == Some(StatusState::Blocked)
        && matches!(entry.status_kind, None | Some(StatusKind::Permission))
        && !app.is_approve_cooling_down(entry.pane_id)
    {
        draw_row_action_btn(
            app,
            frame,
            action_btn,
            AgentPanelHit::Approve(entry.pane_id),
            0.18,
            clip,
            hits,
            |frame, pt, fg, clip| icons::check(frame, pt, 10.5, fg, clip),
        );
        sub_right = action_btn.x - 4.0;
    }

    // 第二行副标题：直接使用缓存中预格式化的状态 + 摘要或目录。
    let sub_row = Rect::new(
        text_x,
        row.y + 26.0,
        (sub_right - text_x).max(24.0),
        18.0,
    );
    let sub_color = match entry.state {
        Some(StatusState::Blocked) => p.warning,
        Some(StatusState::Error) => p.error,
        _ => p.text_muted,
    };
    let shown_sub = truncate_end(frame, &entry.subtitle, app.fonts.ui_small, sub_row.w);
    ui_text_small(
        frame,
        app,
        sub_row.x,
        sub_row,
        &shown_sub,
        sub_color,
        sub_row.intersect(clip),
    );

    let row_hit = row.intersect(clip);
    if row_hit.w > 0.0 && row_hit.h > 0.0 {
        hits.push((row_hit, AgentPanelHit::Row(entry.pane_id)));
    }
    badge_rect
}

#[allow(clippy::too_many_arguments)]
fn draw_row_action_btn(
    app: &App,
    frame: &mut Frame<'_>,
    btn: Rect,
    hit: AgentPanelHit,
    idle_alpha: f32,
    clip: Rect,
    hits: &mut Vec<(Rect, AgentPanelHit)>,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let p = &*app.palette;
    let on = app.agent_panel.hover == Some(hit);
    let fill = if on {
        p.accent
    } else {
        p.accent.alpha(idle_alpha)
    };
    let fg = if on { p.text_on_accent } else { p.accent };
    frame.rect_clipped(btn, btn.h / 2.0, fill, clip);
    draw_icon(frame, center(btn), fg, clip);
    let hit_rect = btn.intersect(clip);
    if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
        hits.push((hit_rect, hit));
    }
}

/// 计算顶部标签栏悬停时对应的左底对齐浮窗锚点（单标签仅 1 个窗格时不弹出）。
fn tab_bar_popover_anchor(app: &App, prev_anchor: Option<PopoverAnchor>) -> Option<PopoverAnchor> {
    let tab_idx = match app.hover {
        Some(HeaderHit::Tab(i) | HeaderHit::Close(i) | HeaderHit::Unpin(i))
            if !app.is_renaming_tab(i) =>
        {
            Some(i)
        }
        _ if prev_anchor.is_some_and(|a| a.from_tab_bar) => match app.agent_panel.hover {
            Some(AgentPanelHit::Popover(tab_idx)) => Some(tab_idx),
            Some(AgentPanelHit::PaneCell(pane_id) | AgentPanelHit::PaneCellApprove(pane_id)) => {
                app.tabs
                    .iter()
                    .position(|t| t.panes().any(|pane| pane.id == pane_id))
            }
            _ => None,
        },
        _ => None,
    }?;
    let tab = app.tabs.get(tab_idx)?;
    if tab.pane_count() < 2 {
        return None;
    }
    let rect = *app.tab_rects.get(tab_idx)?;
    let vis = rect.intersect(app.tab_area);
    if vis.w <= 4.0 || vis.h <= 4.0 {
        return None;
    }
    Some(PopoverAnchor {
        tab_idx,
        anchor: Rect::new(vis.x, rect.y, vis.w, rect.h),
        from_tab_bar: true,
    })
}

/// 在主终端绘制之后、以与 Toast 一致的浮层卡片样式与滑入/淡出动效绘制多窗格小网格
/// （由 Agent 边栏窗格数角标或顶部多窗格标签左底对齐悬停触发）。
pub(super) fn draw_popover(app: &mut App, frame: &mut Frame<'_>) {
    let prev_anchor = app.agent_panel.popover_anchor;
    let next_anchor =
        if !matches!(app.drag, Drag::None) || app.settings.open || app.confirm.is_some() {
            None
        } else if let Some(anchor) = app.agent_panel.sidebar_popover_anchor {
            Some(anchor)
        } else {
            tab_bar_popover_anchor(app, prev_anchor)
        };

    if let Some(next) = next_anchor {
        if app.agent_panel.popover_entered.map(|(t, f, _)| (t, f))
            != Some((next.tab_idx, next.from_tab_bar))
        {
            app.agent_panel.popover_entered =
                Some((next.tab_idx, next.from_tab_bar, std::time::Instant::now()));
        }
        app.agent_panel.popover_leaving = None;
    } else {
        if let Some(prev) = prev_anchor
            && app.animations_enabled()
            && let Some(tab) = app.tabs.get(prev.tab_idx)
        {
            app.agent_panel.popover_leaving = Some((
                tab.id,
                prev.anchor,
                prev.from_tab_bar,
                std::time::Instant::now(),
            ));
        }
        app.agent_panel.popover_entered = None;
    }
    app.agent_panel.popover_anchor = next_anchor;

    if !matches!(app.drag, Drag::None) {
        return;
    }
    let (tab_idx, badge, from_tab_bar, leaving_at) =
        if let Some(anchor) = app.agent_panel.popover_anchor {
            (anchor.tab_idx, anchor.anchor, anchor.from_tab_bar, None)
        } else if let Some((pane_id, b, from_tab, at)) = app.agent_panel.popover_leaving {
            let Some(t) = app
                .tabs
                .iter()
                .position(|tab| tab.panes().any(|p| p.id == pane_id))
            else {
                app.agent_panel.popover_leaving = None;
                return;
            };
            (t, b, from_tab, Some(at))
        } else {
            return;
        };
    let Some(tab) = app.tabs.get(tab_idx) else {
        return;
    };
    let Some(layout) = app.split_layouts.get(tab_idx) else {
        return;
    };
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let (win_w, win_h) = app.window_size;
    let clip = Rect::new(0.0, 0.0, win_w.max(0.0), win_h.max(0.0));
    let body = app.body_rect();
    let width = PANE_GRID_W.min((win_w - 8.0).max(160.0)).round();
    let ratio = if body.w > 1.0 && body.h > 1.0 {
        body.h / body.w
    } else {
        0.5
    };
    let pop_h = (width * ratio).clamp(PANE_GRID_MIN_H, PANE_GRID_MAX_H).round();
    let x = badge.x.round().clamp(4.0, (win_w - width - 4.0).max(4.0));
    let down = badge.bottom() + PANE_GRID_GAP_Y;
    let max_bottom = (win_h - 4.0).max(HEADER_HEIGHT);
    let (base_y, place_below) = if from_tab_bar || down + pop_h <= max_bottom {
        (down.round(), true)
    } else {
        ((badge.y - PANE_GRID_GAP_Y - pop_h).max(HEADER_HEIGHT).round(), false)
    };
    let (opacity, dy) = if let Some(at) = leaving_at {
        let op = popup_leave_opacity(at.elapsed(), app.animations_enabled());
        if op <= 0.01 {
            return;
        }
        (op, 0.0)
    } else if let Some((_, _, at)) = app.agent_panel.popover_entered {
        popup_enter_motion(at.elapsed(), app.animations_enabled(), place_below)
    } else {
        (1.0, 0.0)
    };
    let pop = Rect::new(x, (base_y + dy).round(), width, pop_h);
    let bridge = if place_below {
        Rect::new(pop.x, badge.bottom(), pop.w, (base_y - badge.bottom()).max(0.0))
    } else {
        Rect::new(pop.x, base_y + pop_h, pop.w, (badge.y - (base_y + pop_h)).max(0.0))
    };

    let mut hits = Vec::new();
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, pop, RADIUS_BAR);

        let grid_area = pop.inset(PANE_GRID_PAD, PANE_GRID_PAD);
        let mini_rects = layout.mini_layout(grid_area, PANE_GRID_GAP);
        let tab_is_active = tab_idx == app.active;
        let active_pane_id = tab.id;
        let is_broadcast = layout.broadcast && tab.pane_count() >= 2;
        let zoomed_pane = layout.zoomed;

        for (pane_id, cell) in mini_rects {
            let Some(pane) = tab.panes().find(|pane| pane.id == pane_id) else {
                continue;
            };
            let is_active_cell = tab_is_active && pane_id == active_pane_id;
            let is_hovered = leaving_at.is_none()
                && matches!(
                    app.agent_panel.hover,
                    Some(AgentPanelHit::PaneCell(id) | AgentPanelHit::PaneCellApprove(id))
                        if id == pane_id
                );
            let approve_hit = draw_popover_cell(
                app,
                frame,
                p,
                pane,
                cell,
                clip,
                leaving_at.is_none(),
                from_tab_bar,
                is_active_cell,
                is_hovered,
                is_broadcast,
                zoomed_pane == Some(pane_id),
            );

            if leaving_at.is_none() {
                if let Some(btn_hit) = approve_hit {
                    hits.push((btn_hit, AgentPanelHit::PaneCellApprove(pane_id)));
                }
                let hit_rect = cell.intersect(clip);
                if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
                    hits.push((hit_rect, AgentPanelHit::PaneCell(pane_id)));
                }
            }
        }
    });

    if leaving_at.is_none() {
        let pop_hit = Rect::new(x, base_y, width, pop_h).intersect(clip);
        if pop_hit.w > 0.0 && pop_hit.h > 0.0 {
            hits.push((pop_hit, AgentPanelHit::Popover(tab_idx)));
        }
        let bridge_hit = bridge.intersect(clip);
        if bridge_hit.w > 0.0 && bridge_hit.h > 0.0 {
            hits.push((bridge_hit, AgentPanelHit::Popover(tab_idx)));
        }
        app.agent_panel.hits.splice(0..0, hits);
    }
}

/// 解析浮窗内单个窗格格子的状态色（优先 OSC 7501/启发式状态，其次进程退出/运行态与 `TabMark`）。
fn popover_cell_dot_color(
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    state: Option<StatusState>,
) -> Option<Color> {
    match state {
        Some(StatusState::Blocked) => Some(p.warning),
        Some(StatusState::Error) => Some(p.error),
        Some(StatusState::Working | StatusState::Done) => Some(p.accent),
        Some(StatusState::Idle) => pane
            .busy()
            .is_some()
            .then_some(p.accent)
            .or_else(|| pane.mark().map(|m| super::terminal::mark_color(p, m))),
        None => match pane.ended {
            Some(crate::app::terminal::TabEnd::Exited(0)) => Some(p.text_dim),
            Some(crate::app::terminal::TabEnd::Exited(_) | crate::app::terminal::TabEnd::Disconnected) => {
                Some(p.error)
            }
            None => pane
                .busy()
                .is_some()
                .then_some(p.accent)
                .or_else(|| pane.mark().map(|m| super::terminal::mark_color(p, m))),
        },
    }
}

/// 生成浮窗内窗格格子第二行的精简状态文案与配色。
fn popover_cell_subtitle(
    app: &App,
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    is_active_cell: bool,
    is_broadcast: bool,
    is_zoomed: bool,
    status: Option<&winc_pty::protocol::ProgramStatus>,
) -> (String, Color) {
    if let Some(end) = pane.ended {
        return match end {
            crate::app::terminal::TabEnd::Exited(0) => (tr("已退出", "Exited").to_owned(), p.text_dim),
            crate::app::terminal::TabEnd::Exited(code) => (
                if is_en() {
                    format!("Exited ({code})")
                } else if is_zh_hant() {
                    format!("已結束（{code}）")
                } else {
                    format!("已退出（{code}）")
                },
                p.error,
            ),
            crate::app::terminal::TabEnd::Disconnected => {
                (tr("已断开", "Disconnected").to_owned(), p.error)
            }
        };
    }

    let tag = app.pane_tags.get(&pane.id).map(String::as_str);
    if let Some(st) = status {
        let color = match st.state {
            StatusState::Blocked => p.warning,
            StatusState::Error => p.error,
            StatusState::Working => p.accent,
            StatusState::Done | StatusState::Idle => p.text_dim,
        };
        let label = crate::app::agent_panel::format_status_label(
            false,
            is_active_cell,
            Some(st.state),
            st.kind,
            st.progress,
        );
        let detail = [st.title.as_deref(), st.msg.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|v| !v.is_empty());
        let text = match (tag, detail) {
            (Some(t), Some(d)) => format!("#{t} · {label} · {d}"),
            (Some(t), None) => format!("#{t} · {label}"),
            (None, Some(d)) => format!("{label} · {d}"),
            (None, None) => label,
        };
        return (text, color);
    }

    let mut parts: Vec<String> = Vec::new();
    if is_zoomed {
        parts.push(tr("已放大", "Zoomed").to_owned());
    }
    if let Some(t) = tag {
        parts.push(format!("#{t}"));
    }
    if let Some(proc_name) = pane.busy() {
        parts.push(proc_name.to_owned());
    } else if is_broadcast {
        parts.push(tr("广播中", "Broadcast").to_owned());
    }
    if !parts.is_empty() {
        let color = if is_broadcast && pane.busy().is_none() && tag.is_none() && !is_zoomed {
            p.warning
        } else {
            p.text_dim
        };
        return (parts.join(" · "), color);
    }

    let cwd = crate::paths::shorten_home(&String::from_utf8_lossy(&pane.cwd));
    (cwd, p.text_dim)
}

#[allow(clippy::too_many_arguments)]
fn draw_popover_cell(
    app: &App,
    frame: &mut Frame<'_>,
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    cell: Rect,
    clip: Rect,
    interactive: bool,
    from_tab_bar: bool,
    is_active_cell: bool,
    is_hovered: bool,
    is_broadcast: bool,
    is_zoomed: bool,
) -> Option<Rect> {
    let is_locked = app.locked_panes.contains(&pane.id);
    let agent_info = crate::app::ipc_ops::pane_agent_info(pane);
    let dimmed = !from_tab_bar && app.agent_panel.agents_only && agent_info.is_none();
    let active_fill = over(p.frame_bg, p.current_file);
    let fill_color = if dimmed {
        if is_hovered {
            over(p.frame_bg, p.hover)
        } else {
            p.frame_bg.alpha(0.45)
        }
    } else if is_active_cell {
        if is_hovered {
            over(active_fill, p.hover)
        } else {
            active_fill
        }
    } else if is_hovered {
        over(p.frame_bg, p.hover)
    } else {
        p.frame_bg
    };
    frame.rect_clipped(cell, PANE_CELL_RADIUS, fill_color, clip);

    let border_color = if is_active_cell && !dimmed {
        Some(p.accent.alpha(0.75))
    } else if is_broadcast && !dimmed {
        Some(p.warning.alpha(0.45))
    } else {
        None
    };
    if let Some(bc) = border_color {
        let stroke = Stroke::rounded_rect(cell.inset(0.5, 0.5), PANE_CELL_RADIUS);
        frame.stroke(&stroke, 1.0, bc, clip);
    }

    let cell_clip = cell.intersect(clip);
    if cell_clip.w <= 8.0 || cell_clip.h <= 8.0 {
        return None;
    }

    let eff = crate::app::ipc_ops::effective_status(pane);
    let status_ref = eff.as_ref().map(|(s, _)| s);
    let state = status_ref.map(|s| s.state);
    let kind = status_ref.and_then(|s| s.kind);
    let progress = status_ref.and_then(|s| s.progress);
    let has_progress = progress.is_some() && pane.ended.is_none() && cell.w >= 24.0 && cell.h >= 20.0;
    let show_approve = interactive
        && !dimmed
        && pane.ended.is_none()
        && state == Some(StatusState::Blocked)
        && matches!(kind, None | Some(StatusKind::Permission))
        && !app.is_approve_cooling_down(pane.id)
        && cell.w >= 46.0
        && cell.h >= 22.0;

    let two_line = cell.h >= 34.0 && cell.w >= 54.0;
    let approve_btn = if show_approve {
        let btn_size = 16.0;
        let by = if two_line {
            let bottom_pad = if has_progress { 6.0 } else { 4.0 };
            cell.bottom() - bottom_pad - btn_size
        } else {
            cell.y + (cell.h - btn_size) / 2.0
        };
        Some(Rect::new(cell.right() - 4.0 - btn_size, by, btn_size, btn_size))
    } else {
        None
    };

    let dot_color = popover_cell_dot_color(p, pane, state).map(|c| {
        if dimmed {
            c.alpha(0.45)
        } else {
            c
        }
    });

    let fg = if dimmed {
        if is_hovered {
            p.text_muted
        } else {
            p.text_dim.alpha(0.65)
        }
    } else if pane.ended.is_some() {
        p.text_dim
    } else if is_active_cell || is_hovered {
        p.text
    } else {
        p.text_muted
    };

    let top_row = if two_line {
        Rect::new(cell.x, cell.y + 4.0, cell.w, 16.0)
    } else {
        cell
    };

    let mut right_limit = if !two_line && let Some(btn) = approve_btn {
        btn.x - 4.0
    } else {
        cell.right() - 6.0
    };
    if is_locked && cell.w >= 26.0 && cell.h >= 18.0 {
        let lock_color = if dimmed {
            p.warning.alpha(0.55)
        } else {
            p.warning
        };
        draw_lock_icon(
            frame,
            (right_limit - 3.0, top_row.y + top_row.h / 2.0),
            true,
            lock_color,
            cell_clip,
        );
        right_limit -= 12.0;
    }

    let agent_kind = agent_info.and_then(|(k, _)| k);
    let mut tx = cell.x + 7.0;
    if let Some(dc) = dot_color
        && cell.w >= 26.0
    {
        let dot = Rect::new(tx, top_row.y + (top_row.h - 5.0) / 2.0, 5.0, 5.0);
        frame.rect_clipped(dot, 2.5, dc, cell_clip);
        tx += 9.0;
    }
    if let Some(kind) = agent_kind {
        let icon_size = 11.0;
        if cell.w >= 20.0 && cell.h >= 16.0 {
            let ix = if cell.w < 46.0 {
                cell.x + (cell.w - icon_size) / 2.0
            } else {
                tx
            };
            let icon_rect = Rect::new(
                ix,
                top_row.y + (top_row.h - icon_size) / 2.0,
                icon_size,
                icon_size,
            );
            agent_icons::draw(frame, kind, icon_rect, fg, cell_clip);
            tx += icon_size + 4.0;
        }
    }

    let avail_w = (right_limit - tx).max(0.0);
    if avail_w >= 18.0 && top_row.h >= 14.0 {
        let label = truncate_end(frame, pane.label(), app.fonts.ui_small, avail_w);
        ui_text_small(frame, app, tx, top_row, &label, fg, cell_clip);
    }

    if two_line {
        let (sub_text, raw_sub_color) = popover_cell_subtitle(
            app,
            p,
            pane,
            is_active_cell,
            is_broadcast,
            is_zoomed,
            status_ref,
        );
        if !sub_text.is_empty() {
            let sub_color = if dimmed {
                raw_sub_color.alpha(0.55)
            } else {
                raw_sub_color
            };
            let sub_y = cell.y + 20.0;
            let sub_h = (cell.bottom() - sub_y - if has_progress { 5.0 } else { 3.0 }).max(12.0);
            let sub_right = approve_btn.map_or(cell.right() - 7.0, |b| b.x - 4.0);
            let sub_row = Rect::new(cell.x + 7.0, sub_y, (sub_right - (cell.x + 7.0)).max(0.0), sub_h);
            if sub_row.w >= 18.0 {
                let shown_sub = truncate_end(frame, &sub_text, app.fonts.ui_small, sub_row.w);
                ui_text_small(frame, app, sub_row.x, sub_row, &shown_sub, sub_color, cell_clip);
            }
        }
    }

    if let Some(pct) = progress
        && has_progress
    {
        let bar_w = (cell.w - 10.0).max(0.0);
        let track = Rect::new(cell.x + 5.0, cell.bottom() - 4.0, bar_w, 2.0);
        frame.rect_clipped(track, 1.0, p.hover, cell_clip);
        let fill_w = (bar_w * (f32::from(pct.min(100)) / 100.0)).round();
        if fill_w > 0.5 {
            let bar_color = dot_color.unwrap_or(p.accent);
            frame.rect_clipped(
                Rect::new(track.x, track.y, fill_w, track.h),
                1.0,
                bar_color,
                cell_clip,
            );
        }
    }

    if let Some(btn) = approve_btn {
        let btn_hot = app.agent_panel.hover == Some(AgentPanelHit::PaneCellApprove(pane.id));
        let btn_fill = p.warning.alpha(if btn_hot { 0.30 } else { 0.18 });
        frame.rect_clipped(btn, 4.0, btn_fill, cell_clip);
        icons::check(frame, center(btn), 9.0, p.warning, cell_clip);
        let btn_hit = btn.intersect(clip);
        return (btn_hit.w > 0.0 && btn_hit.h > 0.0).then_some(btn_hit);
    }
    None
}

/// 绘制紧凑锁形图标（10×11 逻辑像素，线宽 1.25px，与 `icons.rs` 风格一致，供 Agent 面板与窗格工具栏共用）。
pub(super) fn draw_lock_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    locked: bool,
    color: Color,
    clip: Rect,
) {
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
