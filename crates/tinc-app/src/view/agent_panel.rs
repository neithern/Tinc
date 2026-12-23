//! Agent 面板左侧边栏绘制（参考 Winc `view/workspace/sidebar.rs`）：
//! 全高贴左停靠在窗口左侧，使用 `p.frame_bg` 底色与 `1px` 右边线，顶部 `TOP_BAR` 右侧放置
//! 「全部 / 仅 Agent」筛选按钮与边栏开关按钮，其下直接为双行紧凑窗格列表（选目标发送模式下
//! 显示紧凑提示头，行内浮动动作以图标按钮 + 工具提示呈现）。

use crate::i18n::tr;

use cpui_render::{Color, Frame, Rect};
use winc_pty::protocol::StatusKind;

use super::*;
use crate::app::agent_panel::{AgentPanelEntry, AgentPanelHit};
use crate::app::{App, Drag, Focus, HEADER_HEIGHT, HeaderHit};
use crate::icons;
use crate::theme::{BUTTON_SMALL, RADIUS_BAR, RADIUS_ISLAND, SIDEBAR_HEADER};

const PAD_X: f32 = 10.0;
const ROW_H: f32 = 60.0;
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
    app.tabs_state.agent_panel.hits.clear();
    let visible_w = app.agent_sidebar_visible_w();
    if visible_w <= 0.0 {
        return;
    }

    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let win_h = app.window_host.window_geometry.window_size.1.max(0.0);
    let Some(panel) = app.agent_sidebar_card_rect() else {
        return;
    };
    let clip = panel.intersect(Rect::new(0.0, 0.0, visible_w, win_h));
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return;
    }

    app.ensure_agent_panel_entries();
    let entries = std::mem::take(&mut app.tabs_state.agent_panel.cached_entries);
    if !entries.is_empty() && app.tabs_state.agent_panel.selected >= entries.len() {
        app.tabs_state.agent_panel.selected = entries.len() - 1;
    }

    // 优先注册右边缘 6px 拖拽热区，确保调宽手感与 Winc 一致。
    if let Some(splitter) = app.agent_sidebar_splitter() {
        app.tabs_state.agent_panel.hits.push((splitter, AgentPanelHit::Resize));
    }

    let picking_target = app.tabs_state.agent_panel.pending_payload.is_some();
    let mut list_hits = Vec::new();

    frame.within(clip, |frame| {
        // 仅在「选择目标发送」模式下保留紧凑提示头与关闭按钮；普通模式直接展示运行中的 Agent 窗格。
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
                app.tabs_state.agent_panel.hover == Some(AgentPanelHit::Close),
                false,
            );
            icons::close(frame, center(close), 6.5, p.text_muted, header.intersect(clip));
            push_clipped_hit(&mut app.tabs_state.agent_panel.hits, close, clip, AgentPanelHit::Close);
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
        app.tabs_state.agent_panel.list_height = list_rect.h;
        app.tabs_state.agent_panel.max_scroll = (total_h - list_rect.h).max(0.0);
        app.tabs_state.agent_panel.scroll = app.tabs_state.agent_panel.scroll.clamp(0.0, app.tabs_state.agent_panel.max_scroll);

        // 列表正文（裁剪在 list_rect 与 clip 的交集内）。
        let list_clip = list_rect.intersect(clip);
        frame.within(list_clip, |frame| {
            if entries.is_empty() {
                let empty_row = Rect::new(list_rect.x + 4.0, list_rect.y, list_rect.w - 8.0, 32.0);
                let msg = if picking_target {
                    tr("暂无可用终端窗格", "No terminal panes")
                } else {
                    tr("暂无运行中的 Agent", "No running Agents")
                };
                ui_text_small(frame, app, empty_row.x, empty_row, msg, p.text_muted, list_clip);
                return;
            }
            let mut y = list_rect.y - app.tabs_state.agent_panel.scroll;
            for (idx, entry) in entries.iter().enumerate() {
                let row = Rect::new(list_rect.x, y, list_rect.w, ROW_H);
                if row.bottom() > list_rect.y && row.y < list_rect.bottom() {
                    draw_entry_row(
                        app,
                        frame,
                        entry,
                        EntryRowState {
                            selected: idx == app.tabs_state.agent_panel.selected,
                            picking_target,
                        },
                        row,
                        list_clip,
                        &mut list_hits,
                    );
                }
                y += ROW_H + ROW_GAP;
            }
        });

        // 列表右侧滚动条（支持悬停/按住加粗与拖动）。
        draw_thin_scrollbar(
            app,
            frame,
            total_h,
            24.0,
            ScrollbarSpec {
                target: crate::app::geometry::ScrollbarTarget::AgentPanel,
                track: Rect::new(panel.right() - 5.0, list_rect.y, 4.0, list_rect.h),
                hit_right: panel.right(),
                scroll: app.tabs_state.agent_panel.scroll,
                max_scroll: app.tabs_state.agent_panel.max_scroll,
                clip,
            },
        );

    });

    app.tabs_state.agent_panel.hits.extend(list_hits);

    // 边栏主体兜底命中（阻止点击穿透到终端）。
    app.tabs_state.agent_panel.hits.push((clip, AgentPanelHit::Sidebar));
    app.tabs_state.agent_panel.cached_entries = entries;
}

#[derive(Clone, Copy)]
struct EntryRowState {
    selected: bool,
    picking_target: bool,
}

fn draw_entry_row(
    app: &App,
    frame: &mut Frame<'_>,
    entry: &AgentPanelEntry,
    state: EntryRowState,
    row: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, AgentPanelHit)>,
) {
    let EntryRowState {
        selected,
        picking_target,
    } = state;
    let p = &*app.theme_state.palette;
    let row_hovered = matches!(
        app.tabs_state.agent_panel.hover,
        Some(
            AgentPanelHit::Row(id)
                | AgentPanelHit::SendTarget(id)
                | AgentPanelHit::Approve(id)
                | AgentPanelHit::LockPane(id)
        ) if id == entry.pane_id
    );
    let keyboard_focus = !picking_target && app.focus == Focus::AgentPanel;
    let bg = if selected && (picking_target || keyboard_focus) {
        if app.window_host.flags.focused && app.focus == Focus::AgentPanel {
            Some(p.selected)
        } else {
            Some(p.selected_unfocused)
        }
    } else if entry.is_active && !picking_target && !keyboard_focus {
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

    let top_y = row.y + 4.0;
    let top_h = BUTTON_SMALL;
    let row_surface_bg = if app.per_pixel_transparent() {
        p.frame_bg.alpha(0.0)
    } else {
        bg.map_or(p.frame_bg, |fill| over(p.frame_bg, fill))
    };
    let text_x = if let Some(kind) = entry.agent_kind {
        // 方案 A（微条合一 + 徽章与标题同行）：14px 原色图标居中对齐第一行标题，下方紧贴微流光/进度条，左上角镂空角标，Idle 零光条零圆点。
        let base_icon_color = if entry.ended {
            p.text_dim
        } else if entry.is_active || row_hovered {
            p.text
        } else {
            p.text_muted
        };
        draw_pane_agent_badge(
            app,
            frame,
            PaneBadgeSpec {
                agent_kind: Some(kind),
                icon_center: (row.x + 16.0, top_y + top_h / 2.0),
                icon_size: 14.0,
                bar_h: 2.0,
                visual_state: entry.visual_state,
                progress: entry.progress,
                base_icon_color,
                surface_bg: row_surface_bg,
                dot_center: (row.x + 7.5, row.y + 7.5),
                fallback_dot: None,
            },
            clip,
        );
        row.x + 28.0
    } else {
        // 无 Agent 图标的普通终端窗格保留左上角状态指示器。
        if !draw_pane_agent_badge(
            app,
            frame,
            PaneBadgeSpec {
                agent_kind: None,
                icon_center: (0.0, 0.0),
                icon_size: 0.0,
                bar_h: 0.0,
                visual_state: entry.visual_state,
                progress: None,
                base_icon_color: p.text_muted,
                surface_bg: row_surface_bg,
                dot_center: (row.x + 7.5, row.y + 7.5),
                fallback_dot: None,
            },
            clip,
        ) && entry.visual_state == crate::app::agent_panel::AgentVisualState::Idle
            && let Some(mark) = entry.mark
        {
            super::terminal::draw_status_dot(frame, row, super::terminal::mark_color(p, mark), clip);
        }
        row.x + 10.0
    };

    // 第一行标题右侧：与窗格内一致的锁定状态按钮（已锁常驻，未锁悬停显现）与紧凑百分比。
    let mut top_right = row.right() - 8.0;
    if entry.locked || (row_hovered && !picking_target) {
        let lock_hit_kind = AgentPanelHit::LockPane(entry.pane_id);
        let lock_btn = Rect::new(
            row.right() - 4.0 - BUTTON_SMALL,
            top_y,
            BUTTON_SMALL,
            BUTTON_SMALL,
        );
        let lock_hovered = app.tabs_state.agent_panel.hover == Some(lock_hit_kind);
        draw_lock_button(frame, p, lock_btn, entry.locked, lock_hovered, clip);
        push_clipped_hit(hits, lock_btn, clip, lock_hit_kind);
        top_right = lock_btn.x - 4.0;
    }
    if !entry.ended
        && entry.visual_state == crate::app::agent_panel::AgentVisualState::Working
        && let Some(pct) = entry.progress
    {
        let mut pct_buf = [0u8; 4];
        let pct_label = format_pct_stack(pct.min(100), &mut pct_buf);
        let pct_w = frame.measure(cpui_render::Font::ui(app.theme_state.fonts.ui_small), pct_label).ceil();
        let pct_x = top_right - pct_w;
        let pct_row = Rect::new(pct_x, top_y, pct_w, top_h);
        ui_text_small(frame, app, pct_x, pct_row, pct_label, p.accent, pct_row.intersect(clip));
        top_right = pct_x - 6.0;
    }

    let top_w = (top_right - text_x - 2.0).max(24.0);
    let top_row = Rect::new(text_x, top_y, top_w, top_h);
    {
        let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
        let shown_heading = cache.fit_cached(
            frame,
            app.theme_state.fonts.ui,
            top_row.w,
            false,
            &entry.heading,
        );
        ui_text(
            frame,
            app,
            text_x,
            top_row,
            shown_heading,
            if entry.ended { p.text_dim } else { p.text },
            top_row.intersect(clip),
        );
    }

    // 第二行右侧紧凑操作按钮（一键发送 / 一键允许），固定在右下角避免与右上角窗格数冲突。
    let mut sub_right = row.right() - 8.0;
    let action_btn = Rect::new(
        row.right() - 4.0 - BUTTON_SMALL,
        row.bottom() - 4.0 - BUTTON_SMALL,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    if picking_target {
        draw_row_action_btn(
            app,
            frame,
            RowActionBtn {
                rect: action_btn,
                hit: AgentPanelHit::SendTarget(entry.pane_id),
                idle_alpha: 0.16,
                clip,
            },
            hits,
            icons::external,
        );
        sub_right = action_btn.x - 4.0;
    } else if !entry.ended
        && entry.visual_state == crate::app::agent_panel::AgentVisualState::Blocked
        && matches!(entry.status_kind, None | Some(StatusKind::Permission))
        && !app.is_approve_cooling_down(entry.pane_id)
    {
        draw_row_action_btn(
            app,
            frame,
            RowActionBtn {
                rect: action_btn,
                hit: AgentPanelHit::Approve(entry.pane_id),
                idle_alpha: 0.18,
                clip,
            },
            hits,
            |frame, pt, fg, clip| icons::check(frame, pt, 10.5, fg, clip),
        );
        sub_right = action_btn.x - 4.0;
    }

    // 第二行副标题：展示 Hook/OSC 7501 摘要或工作目录（不含状态文字前缀）。
    let sub_row = Rect::new(
        text_x,
        row.y + 32.0,
        (sub_right - text_x).max(24.0),
        BUTTON_SMALL,
    );
    {
        let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
        let shown_sub = cache.fit_cached(
            frame,
            app.theme_state.fonts.ui_small,
            sub_row.w,
            false,
            &entry.subtitle,
        );
        ui_text_small(
            frame,
            app,
            sub_row.x,
            sub_row,
            shown_sub,
            crate::app::agent_panel::agent_state_text_color(p, entry.visual_state),
            sub_row.intersect(clip),
        );
    }

    let row_hit = row.intersect(clip);
    if row_hit.w > 0.0 && row_hit.h > 0.0 {
        hits.push((row_hit, AgentPanelHit::Row(entry.pane_id)));
    }
}

#[derive(Clone, Copy)]
struct RowActionBtn {
    rect: Rect,
    hit: AgentPanelHit,
    idle_alpha: f32,
    clip: Rect,
}

fn draw_row_action_btn(
    app: &App,
    frame: &mut Frame<'_>,
    btn: RowActionBtn,
    hits: &mut Vec<(Rect, AgentPanelHit)>,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let RowActionBtn {
        rect: btn,
        hit,
        idle_alpha,
        clip,
    } = btn;
    let p = &*app.theme_state.palette;
    let on = app.tabs_state.agent_panel.hover == Some(hit);
    let fill = if on {
        p.accent
    } else {
        p.accent.alpha(idle_alpha)
    };
    let fg = if on { p.text_on_accent } else { p.accent };
    frame.rect_clipped(btn, btn.h / 2.0, fill, clip);
    draw_icon(frame, center(btn), fg, clip);
    push_clipped_hit(hits, btn, clip, hit);
}

/// 计算顶部标签栏悬停时对应的左底对齐浮窗锚点（单标签仅 1 个窗格时不弹出）。
fn tab_bar_popover_anchor(app: &App, prev_open: bool) -> Option<(usize, Rect)> {
    let tab_idx = match app.tabs_state.header_state.hover_state.hover {
        Some(HeaderHit::Tab(i) | HeaderHit::Close(i) | HeaderHit::Unpin(i))
            if !app.is_renaming_tab(i) =>
        {
            Some(i)
        }
        _ if prev_open => match app.tabs_state.agent_panel.hover {
            Some(AgentPanelHit::Popover(tab_idx)) => Some(tab_idx),
            Some(AgentPanelHit::PaneCell(pane_id) | AgentPanelHit::PaneCellApprove(pane_id)) => {
                app.tab_index_for_pane(pane_id)
            }
            _ => None,
        },
        _ => None,
    }?;
    let tab = app.tabs_state.tabs.get(tab_idx)?;
    if tab.pane_count() < 2 {
        return None;
    }
    let rect = *app.tabs_state.header_state.tab_rects.get(tab_idx)?;
    let vis = rect.intersect(app.tabs_state.header_state.tab_area);
    if vis.w <= 4.0 || vis.h <= 4.0 {
        return None;
    }
    Some((tab_idx, Rect::new(vis.x, rect.y, vis.w, rect.h)))
}

/// 在主终端绘制之后、以与 Toast 一致的浮层卡片样式与滑入/淡出动效绘制顶部多窗格标签左底对齐的悬浮小网格。
pub(super) fn draw_popover(app: &mut App, frame: &mut Frame<'_>) {
    let prev_anchor = app.tabs_state.agent_panel.popover_anchor;
    let next_anchor =
        if !matches!(app.pointer.drag, Drag::None) || app.settings.open || app.window_host.confirm.is_some() {
            None
        } else {
            tab_bar_popover_anchor(app, prev_anchor.is_some())
        };

    if let Some((tab_idx, _)) = next_anchor {
        if app.tabs_state.agent_panel.popover_entered.map(|(t, _)| t) != Some(tab_idx) {
            app.tabs_state.agent_panel.popover_entered = Some((tab_idx, std::time::Instant::now()));
        }
        app.tabs_state.agent_panel.popover_leaving = None;
    } else {
        if let Some((tab_idx, rect)) = prev_anchor
            && app.animations_enabled()
            && let Some(tab) = app.tabs_state.tabs.get(tab_idx)
        {
            app.tabs_state.agent_panel.popover_leaving = Some((tab.id, rect, std::time::Instant::now()));
        }
        app.tabs_state.agent_panel.popover_entered = None;
    }
    app.tabs_state.agent_panel.popover_anchor = next_anchor;

    if !matches!(app.pointer.drag, Drag::None) {
        return;
    }
    let (tab_idx, badge, leaving_at) = if let Some((t, rect)) = app.tabs_state.agent_panel.popover_anchor {
        (t, rect, None)
    } else if let Some((pane_id, rect, at)) = app.tabs_state.agent_panel.popover_leaving {
        let Some(t) = app.tab_index_for_pane(pane_id) else {
            app.tabs_state.agent_panel.popover_leaving = None;
            return;
        };
        (t, rect, Some(at))
    } else {
        return;
    };
    app.sync_agent_snapshots();
    let Some(tab) = app.tabs_state.tabs.get(tab_idx) else {
        return;
    };
    let Some(layout) = app.tabs_state.split_layouts.get(tab_idx) else {
        return;
    };
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let (win_w, win_h) = app.window_host.window_geometry.window_size;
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
    let base_y = (badge.bottom() + PANE_GRID_GAP_Y).round();
    let Some((opacity, dy)) = popup_frame_motion(
        app.tabs_state.agent_panel.popover_entered.map(|(_, at)| at),
        leaving_at,
        app.animations_enabled(),
        true,
    ) else {
        return;
    };
    let pop = Rect::new(x, (base_y + dy).round(), width, pop_h);
    let (_, enter_scale) = app
        .tabs_state.agent_panel
        .popover_entered
        .filter(|_| leaving_at.is_none())
        .map_or((1.0, 1.0), |(_, at)| {
            popup_enter_scale(at.elapsed(), app.animations_enabled())
        });
    let pop_surface = popup_scale_rect(pop, PopupAnchor::TopCenter, enter_scale);
    let bridge = Rect::new(
        pop.x,
        badge.bottom(),
        pop.w,
        (base_y - badge.bottom()).max(0.0),
    );

    let mut hits = Vec::new();
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, pop_surface, RADIUS_BAR);

        let grid_area = pop.inset(PANE_GRID_PAD, PANE_GRID_PAD);
        let mini_rects = layout.mini_layout(grid_area, PANE_GRID_GAP);
        let tab_is_active = tab_idx == app.tabs_state.active;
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
                    app.tabs_state.agent_panel.hover,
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
                PopoverCellFlags {
                    interactive: leaving_at.is_none(),
                    is_active_cell,
                    is_hovered,
                    is_broadcast,
                    is_zoomed: zoomed_pane == Some(pane_id),
                },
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
        app.tabs_state.agent_panel.hits.splice(0..0, hits);
    }
}

/// 解析浮窗内单个窗格格子的状态色（直接从统一 `AgentVisualState` 派生，空闲时回退到进程忙态/命令块标记）。
fn popover_cell_dot_color(
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    visual_state: crate::app::agent_panel::AgentVisualState,
) -> Option<Color> {
    if let Some(color) = crate::app::agent_panel::agent_state_dot_color(p, visual_state) {
        return Some(color);
    }
    match visual_state {
        crate::app::agent_panel::AgentVisualState::Ended => match pane.ended {
            Some(crate::app::terminal::TabEnd::Exited(0)) => Some(p.text_dim),
            Some(
                crate::app::terminal::TabEnd::Exited(_)
                | crate::app::terminal::TabEnd::Disconnected,
            ) => Some(p.error),
            None => None,
        },
        crate::app::agent_panel::AgentVisualState::Idle => pane
            .busy()
            .is_some()
            .then_some(p.accent)
            .or_else(|| pane.mark().map(|m| super::terminal::mark_color(p, m))),
        _ => None,
    }
}

/// 将 `0..=100` 百分比零堆分配格式化到 4 字节栈缓冲（如 `"85%"`）。
fn format_pct_stack(pct: u8, buf: &mut [u8; 4]) -> &str {
    let n = pct.min(100);
    let len = if n >= 100 {
        buf[0] = b'1';
        buf[1] = b'0';
        buf[2] = b'0';
        buf[3] = b'%';
        4
    } else if n >= 10 {
        buf[0] = b'0' + (n / 10);
        buf[1] = b'0' + (n % 10);
        buf[2] = b'%';
        3
    } else {
        buf[0] = b'0' + n;
        buf[1] = b'%';
        2
    };
    // SAFETY: 仅写入 ASCII 数字与 '%'，保证合法 UTF-8。
    std::str::from_utf8(&buf[..len]).unwrap_or("0%")
}

/// 生成浮窗内窗格格子第二行的精简文案与配色（写入复用缓冲，零 `Vec<String>` 分配）。
fn popover_cell_subtitle(
    app: &App,
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    is_broadcast: bool,
    is_zoomed: bool,
    snap: Option<&crate::app::agent_panel::PaneAgentSnapshot>,
    out: &mut String,
) -> Color {
    use std::fmt::Write as _;
    out.clear();
    if let Some(end) = pane.ended {
        return match end {
            crate::app::terminal::TabEnd::Exited(0) => {
                out.push_str(tr("已退出", "Exited"));
                p.text_dim
            }
            crate::app::terminal::TabEnd::Exited(code) => {
                match crate::i18n::locale() {
                    winc_i18n::Locale::EnUs => {
                        let _ = write!(out, "Exited ({code})");
                    }
                    winc_i18n::Locale::ZhCn => {
                        let _ = write!(out, "已退出（{code}）");
                    }
                }
                p.error
            }
            crate::app::terminal::TabEnd::Disconnected => {
                out.push_str(tr("已断开", "Disconnected"));
                p.error
            }
        };
    }

    let tag = app.tabs_state.pane_ui.pane_tags.get(&pane.id).map(String::as_str);
    if let Some(st) = snap
        && !st.summary.is_empty()
    {
        if let Some(t) = tag {
            out.push('#');
            out.push_str(t);
            out.push_str(" · ");
        }
        out.push_str(&st.summary);
        return crate::app::agent_panel::agent_state_text_color(p, st.visual_state);
    }

    let push_sep = |buf: &mut String| {
        if !buf.is_empty() {
            buf.push_str(" · ");
        }
    };
    if is_zoomed {
        out.push_str(tr("已放大", "Zoomed"));
    }
    if let Some(t) = tag {
        push_sep(out);
        out.push('#');
        out.push_str(t);
    }
    if let Some(proc_name) = pane.busy() {
        push_sep(out);
        out.push_str(proc_name);
    } else if is_broadcast {
        push_sep(out);
        out.push_str(tr("广播中", "Broadcast"));
    }
    if !out.is_empty() {
        return if is_broadcast && pane.busy().is_none() && tag.is_none() && !is_zoomed {
            p.warning
        } else {
            p.text_dim
        };
    }

    let cwd = crate::paths::shorten_home(&String::from_utf8_lossy(&pane.cwd));
    out.push_str(&cwd);
    p.text_dim
}

#[derive(Clone, Copy)]
struct PopoverCellFlags {
    interactive: bool,
    is_active_cell: bool,
    is_hovered: bool,
    is_broadcast: bool,
    is_zoomed: bool,
}

fn draw_popover_cell(
    app: &App,
    frame: &mut Frame<'_>,
    p: &Palette,
    pane: &crate::app::terminal::TermTab,
    cell: Rect,
    clip: Rect,
    flags: PopoverCellFlags,
) -> Option<Rect> {
    let PopoverCellFlags {
        interactive,
        is_active_cell,
        is_hovered,
        is_broadcast,
        is_zoomed,
    } = flags;
    use crate::app::agent_panel::AgentVisualState;
    let is_locked = app.tabs_state.pane_ui.locked_panes.contains(&pane.id);
    let snap = app.pane_agent_snapshot(pane.id);
    let active_fill = over(p.frame_bg, p.current_file);
    let base_fill = if is_active_cell {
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
    let fill_color = app
        .pane_backend_tint(pane)
        .overlay_color(p, is_active_cell)
        .map_or(base_fill, |overlay| over(base_fill, overlay));
    frame.rect_clipped(cell, PANE_CELL_RADIUS, fill_color, clip);

    let border_color = if is_active_cell {
        Some(p.accent.alpha(0.75))
    } else if is_broadcast {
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

    let visual_state = snap.map_or(
        if pane.ended.is_some() {
            AgentVisualState::Ended
        } else {
            AgentVisualState::Idle
        },
        |s| s.visual_state,
    );
    let kind = snap.and_then(|s| s.status_kind);
    let progress = snap.and_then(|s| s.progress);
    let has_progress = progress.is_some() && pane.ended.is_none() && cell.w >= 24.0 && cell.h >= 20.0;
    let show_approve = interactive
        && pane.ended.is_none()
        && visual_state == AgentVisualState::Blocked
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

    let dot_color = popover_cell_dot_color(p, pane, visual_state);

    let fg = if pane.ended.is_some() {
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
        draw_lock_icon(
            frame,
            (right_limit - 3.0, top_row.y + top_row.h / 2.0),
            true,
            p.warning,
            cell_clip,
        );
        right_limit -= 12.0;
    }

    let agent_kind = snap.and_then(|s| s.agent_kind);
    let mut tx = cell.x + 7.0;
    let drew_agent_icon = if let Some(kind) = agent_kind
        && cell.w >= 20.0
        && cell.h >= 16.0
    {
        // 与顶栏标签、Agent 面板完全一致：直接复用官方原色图标 + 底部微流光/实测进度/琥珀呼吸条 + 镂空角标。
        let icon_size = 11.5;
        let cx = if cell.w < 46.0 {
            cell.x + cell.w / 2.0
        } else {
            tx + icon_size / 2.0
        };
        let cy = top_row.y + top_row.h / 2.0;
        draw_pane_agent_badge(
            app,
            frame,
            PaneBadgeSpec {
                agent_kind: Some(kind),
                icon_center: (cx, cy),
                icon_size,
                bar_h: 1.6,
                visual_state,
                progress: if pane.ended.is_none() { progress } else { None },
                base_icon_color: fg,
                surface_bg: fill_color,
                dot_center: (tx + 2.5, cy),
                fallback_dot: None,
            },
            cell_clip,
        );
        if cell.w >= 46.0 {
            tx += icon_size + 5.0;
        }
        true
    } else {
        if cell.w >= 26.0
            && draw_pane_agent_badge(
                app,
                frame,
                PaneBadgeSpec {
                    agent_kind: None,
                    icon_center: (0.0, 0.0),
                    icon_size: 0.0,
                    bar_h: 0.0,
                    visual_state,
                    progress: None,
                    base_icon_color: fg,
                    surface_bg: fill_color,
                    dot_center: (tx + 2.5, top_row.y + top_row.h / 2.0),
                    fallback_dot: dot_color,
                },
                cell_clip,
            )
        {
            tx += 9.0;
        }
        false
    };

    let avail_w = (right_limit - tx).max(0.0);
    if cell.w >= 46.0 && avail_w >= 18.0 && top_row.h >= 14.0 {
        let heading = crate::app::agent_panel::resolve_agent_pane_heading(
            snap.and_then(|s| s.agent_name.as_deref()),
            &pane.title,
            pane.label(),
        );
        let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
        let label = cache.fit_cached(frame, app.theme_state.fonts.ui_small, avail_w, false, heading);
        ui_text_small(frame, app, tx, top_row, label, fg, cell_clip);
    }

    if two_line {
        let mut sub_text = app.runtime_caches.render_cache.scratch.text.borrow_mut();
        let sub_color = popover_cell_subtitle(
            app,
            p,
            pane,
            is_broadcast,
            is_zoomed,
            snap,
            &mut sub_text,
        );
        if !sub_text.is_empty() {
            let sub_y = cell.y + 21.0;
            let show_bottom_bar = has_progress && !drew_agent_icon;
            let sub_h =
                (cell.bottom() - sub_y - if show_bottom_bar { 5.0 } else { 3.0 }).max(12.0);
            let sub_right = approve_btn.map_or(cell.right() - 7.0, |b| b.x - 4.0);
            let sub_row = Rect::new(cell.x + 7.0, sub_y, (sub_right - (cell.x + 7.0)).max(0.0), sub_h);
            if sub_row.w >= 18.0 {
                let mut cache = app.runtime_caches.render_cache.text_cache.borrow_mut();
                let shown_sub = cache.fit_cached(
                    frame,
                    app.theme_state.fonts.ui_small,
                    sub_row.w,
                    false,
                    &sub_text,
                );
                ui_text_small(frame, app, sub_row.x, sub_row, shown_sub, sub_color, cell_clip);
            }
        }
    }

    if !drew_agent_icon
        && let Some(pct) = progress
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
        let btn_hot = app.tabs_state.agent_panel.hover == Some(AgentPanelHit::PaneCellApprove(pane.id));
        let btn_fill = p.warning.alpha(if btn_hot { 0.30 } else { 0.18 });
        frame.rect_clipped(btn, 4.0, btn_fill, cell_clip);
        icons::check(frame, center(btn), 9.0, p.warning, cell_clip);
        let btn_hit = btn.intersect(clip);
        return (btn_hit.w > 0.0 && btn_hit.h > 0.0).then_some(btn_hit);
    }
    None
}

/// 窗格 Agent 徽标或状态点绘制规格。
#[derive(Clone, Copy)]
struct PaneBadgeSpec {
    agent_kind: Option<crate::agent::AgentKind>,
    icon_center: (f32, f32),
    icon_size: f32,
    bar_h: f32,
    visual_state: crate::app::agent_panel::AgentVisualState,
    progress: Option<u8>,
    base_icon_color: Color,
    surface_bg: Color,
    dot_center: (f32, f32),
    fallback_dot: Option<Color>,
}

/// 统一绘制窗格的 Agent 图标或回退状态点（供侧边栏行与标签悬停 Popover 单元格共用）；
/// 返回是否实际绘制了图标或状态点。
fn draw_pane_agent_badge(
    app: &App,
    frame: &mut Frame<'_>,
    spec: PaneBadgeSpec,
    clip: Rect,
) -> bool {
    let PaneBadgeSpec {
        agent_kind,
        icon_center,
        icon_size,
        bar_h,
        visual_state,
        progress,
        base_icon_color,
        surface_bg,
        dot_center,
        fallback_dot,
    } = spec;
    let p = &*app.theme_state.palette;
    let anim = super::terminal::AgentAnim::from_app(app);
    if let Some(kind) = agent_kind {
        super::terminal::draw_agent_icon_with_status(
            frame,
            p,
            super::terminal::AgentIconSpec {
                kind,
                center: icon_center,
                icon_size,
                bar_h,
                state: visual_state,
                progress,
                base_icon_color,
                cutout_bg: surface_bg,
            },
            anim,
            clip,
        );
        return true;
    }
    if let Some(dc) = crate::app::agent_panel::agent_state_dot_color(p, visual_state) {
        super::terminal::draw_agent_status_indicator(
            frame,
            dot_center,
            dc,
            visual_state,
            anim,
            1.0,
            clip,
        );
        return true;
    }
    if let Some(dc) = fallback_dot {
        let dot = Rect::new(dot_center.0 - 2.5, dot_center.1 - 2.5, 5.0, 5.0);
        frame.rect_clipped(dot, 2.5, dc, clip);
        return true;
    }
    false
}
