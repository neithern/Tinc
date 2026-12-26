//! 终端主窗口视图绘制（镜像 `winc-app/src/view/terminal.rs` 与 `tabs.rs`）：
//! 顶栏标签（自适应宽度、横向滚动与渐隐、标签分隔线、状态点、圆底关闭按钮、内联重命名）、
//! 「连接至…」SSH 目标菜单按钮、拆分窗格、终端网格（零拷贝挂载 `winc-app` 的 `grid.rs` 与 `powerline.rs`）、
//! 命令块色带、折叠行胶囊、命令结果与耗时、吸顶命令行与阴影、退出提示与重启按钮、查找条（含 `Aa`/`ab`/`.*`
//! 开关与滚动条匹配刻度）、OSC 8 与纯文本网址 `⌘+悬停` 多行下划线与悬浮卡片、光标与输入法组字。

use crate::i18n::tr;
/// 直接零拷贝挂载 `winc-app` 的 Unicode 制表符像素对齐矢量绘制模块。
#[path = "../../../../vendor/winc/crates/winc-app/src/view/terminal/box_drawing.rs"]
mod box_drawing;

/// 直接零拷贝挂载 `winc-app` 的 Powerline 符号矢量绘制模块。
#[path = "../../../../vendor/winc/crates/winc-app/src/view/terminal/powerline.rs"]
mod powerline;

/// 直接零拷贝挂载 `winc-app` 的终端网格绘制、光标与输入法组字模块。
#[path = "../../../../vendor/winc/crates/winc-app/src/view/terminal/grid.rs"]
mod grid;

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_pty::protocol::{
    Attrs, Block, Color as TermColor, Line, Modes, StatusState, Style, Underline,
};
use winc_pty::width::cells;

use super::*;
use crate::app::terminal::{
    BAND_X, FIND_OPTIONS_MIN, MARK_W, TAB_GAP, TabEnd, TabMark, TermTab, ViewRow, fit_named_tabs,
    format_duration,
};
use crate::app::{App, Focus, HEADER_HEIGHT, HeaderHit, TAB_PILL_HEIGHT, TermFind};
use crate::field::TextField;
use crate::icons;
use crate::theme::{
    BUTTON, BUTTON_GAP, BUTTON_SMALL, ISLAND_MARGIN, Palette, RADIUS_BAR, RADIUS_ROW, RADIUS_TAB,
    TOGGLE_W, TOP_BAR,
};
use grid::{Colors, draw_cursor, draw_images, draw_line, draw_preedit, preedit_x, width_at};

/// 标签栏超出宽度时两端渐隐的宽度（逻辑像素，与 Winc `view/workspace/top_bar.rs` 一致）。
const TAB_FADE: f32 = 24.0;
/// 最右端的按钮离窗口右边的距离（逻辑像素），与 Winc 一致。
const BUTTONS_END: f32 = 8.0;
/// 成功命令色带的不透明度（0–1），与 Winc 一致。
const SUCCESS_BAND_ALPHA: f32 = 0.45;
/// 「重新启动」按钮上回车图标占的宽度，含与文字的间距（逻辑像素）。
const RESTART_ICON: f32 = icons::RETURN_KEY_WIDTH + 5.0;
/// 显示命令时长的下限（毫秒）。
const MIN_SHOWN_DURATION: u32 = 50;

/// 当前帧转菊花图标的归一化角度（关闭动画时固定为 `0.0`）。
pub(super) fn spinner_turn(app: &App) -> f32 {
    if app.animations_enabled() {
        icons::spin_turn()
    } else {
        0.0
    }
}

/// 绘制 Tinc 主窗口的顶栏标签、终端窗格、查找条与浮动提示条。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    app.tabs_state.header_state.header_hits.clear();
    app.tabs_state.agent_panel.session_history.begin_frame();
    draw_header(app, frame);
    let frame_bg = app.chrome_frame_bg();
    let per_pixel_alpha = app.per_pixel_transparent();
    with_terminal_palette(app, |app| {
        draw_panes(app, frame, frame_bg, per_pixel_alpha);
        draw_find(app, frame);
    });
    session_history::draw_session_history_tooltip(app, frame);
    palette::draw_command_palette(app, frame);
    let upload_rect = draw_upload_toast(app, frame);
    draw_error_toast(app, frame, upload_rect);
}

/// 在绘制终端窗格与查找条期间临时切换至独立的 `terminal_palette`（对齐 Winc `d0f3ecfd2`）。
fn with_terminal_palette(app: &mut App, draw: impl FnOnce(&mut App)) {
    if std::sync::Arc::ptr_eq(&app.theme_state.palette, &app.theme_state.terminal_palette) {
        draw(app);
        return;
    }
    let saved = std::mem::replace(&mut app.theme_state.palette, std::sync::Arc::clone(&app.theme_state.terminal_palette));
    draw(app);
    app.theme_state.palette = saved;
}


mod overlays;
mod palette;
mod session_history;
mod tab_bar;

use overlays::{draw_error_toast, draw_find, draw_find_marks, draw_upload_toast};
#[cfg(test)]
use overlays::FindMarkLayout;
use tab_bar::draw_header;
pub(super) use tab_bar::{
    AgentAnim, AgentIconSpec, draw_agent_icon_with_status, draw_agent_status_indicator,
    draw_status_dot, mark_color,
};

/// 在圆角岛屿区域内绘制窗格内容：
/// - 逐像素透明模式下先在四角垫入半透明 `frame_bg`，再通过 `within_rounded` 精确保留圆角外侧像素；
/// - 纯不透明模式下沿用 `round_surface_corners` 直接修圆四角。
fn paint_pane_island(
    frame: &mut Frame<'_>,
    rect: Rect,
    corners: [f32; 4],
    frame_bg: Color,
    per_pixel_alpha: bool,
    paint: impl FnOnce(&mut Frame<'_>),
) {
    if per_pixel_alpha {
        frame.round_surface_corners(rect, corners, frame_bg);
        frame.within_rounded(rect, corners, (0, 0), (0, 0, i32::MAX, i32::MAX), paint);
    } else {
        paint(frame);
        frame.round_surface_corners(rect, corners, frame_bg);
    }
}

/// 绘制当前标签的全部拆分窗格及分隔线。
fn draw_panes(app: &mut App, frame: &mut Frame<'_>, frame_bg: Color, per_pixel_alpha: bool) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let body = app.body_rect();
    let pane_bg = app.pane_surface_bg(p.editor_bg);
    if app.tabs_state.tabs.is_empty() {
        if let Some(err) = app.tabs_state.header_state.toast.error.clone() {
            let corners = app.island_corners(body);
            paint_pane_island(frame, body, corners, frame_bg, per_pixel_alpha, |frame| {
                frame.surface_clipped(body, 0.0, pane_bg, body);
                let grid = app.grid_rect_for(body);
                let row = Rect::new(grid.x, grid.y, grid.w, app.theme_state.fonts.terminal_line_height);
                ui_text(frame, app, grid.x, row, &err, p.error, grid);
            });
        } else if per_pixel_alpha {
            frame.surface(body, frame_bg);
        }
        return;
    }
    let Some(tab) = app.tabs_state.tabs.get(app.tabs_state.active) else {
        if per_pixel_alpha {
            frame.surface(body, frame_bg);
        }
        return;
    };
    let (rects, dividers) = app.active_pane_layout();
    if per_pixel_alpha {
        for divider in &dividers {
            frame.surface(divider.rect, frame_bg);
        }
    }
    let focused_at = tab.pane_at();
    let mut pane_ids = std::mem::take(&mut app.runtime_caches.render_cache.scratch.pane_ids);
    pane_ids.clear();
    pane_ids.extend(tab.split_order().into_iter().map(|p| p.id));
    let pane_count = pane_ids.len();
    let zoomed = app.active_tab_zoomed();
    let broadcasting = app.active_tab_broadcast().is_some();
    let find_bar = app.find_bar_rect();
    let mut marks = std::mem::take(&mut app.runtime_caches.render_cache.scratch.marks);

    // 统一维护窗格浮动工具栏的滑入/淡出时间戳（与预览浮窗 `draw_popover` 同一套状态机）。
    let pane_fits_toolbar = |pid: u16| {
        pane_ids
            .iter()
            .position(|&id| id == pid)
            .and_then(|idx| rects.get(idx).copied().flatten())
            .is_some_and(|r| r.w >= 148.0 && r.h >= 60.0)
    };
    let toolbar_suppressed = app.settings.open || app.window_host.confirm.is_some();
    let next_toolbar_pane = (!toolbar_suppressed)
        .then_some(app.tabs_state.header_state.hover_state.hover_pane)
        .flatten()
        .filter(|&pid| pane_fits_toolbar(pid));
    let prev_toolbar_pane = app.tabs_state.header_state.toolbar_entered.map(|(pid, _)| pid);
    if let Some(pid) = next_toolbar_pane {
        if prev_toolbar_pane != Some(pid) {
            if let Some(old_pid) = prev_toolbar_pane
                && app.animations_enabled()
                && pane_fits_toolbar(old_pid)
                && !app.is_pane_locked(old_pid)
            {
                app.tabs_state.header_state.toolbar_leaving = Some((old_pid, std::time::Instant::now()));
            }
            app.tabs_state.header_state.toolbar_entered = Some((pid, std::time::Instant::now()));
        }
        if app.tabs_state.header_state.toolbar_leaving.is_some_and(|(lpid, _)| lpid == pid) {
            app.tabs_state.header_state.toolbar_leaving = None;
        }
    } else {
        if let Some(old_pid) = prev_toolbar_pane
            && !toolbar_suppressed
            && app.animations_enabled()
            && pane_fits_toolbar(old_pid)
            && !app.is_pane_locked(old_pid)
        {
            app.tabs_state.header_state.toolbar_leaving = Some((old_pid, std::time::Instant::now()));
        } else if toolbar_suppressed {
            app.tabs_state.header_state.toolbar_leaving = None;
        }
        app.tabs_state.header_state.toolbar_entered = None;
    }
    if app
        .tabs_state.header_state.toolbar_leaving
        .is_some_and(|(lpid, _)| !pane_fits_toolbar(lpid))
    {
        app.tabs_state.header_state.toolbar_leaving = None;
    }

    for (i, &pane_id) in pane_ids.iter().enumerate() {
        let Some(rect) = rects.get(i).copied().flatten() else {
            continue;
        };
        let is_active_pane = i == focused_at;
        let pane_focused = app.window_host.flags.focused && is_active_pane && app.focus == Focus::Terminal;
        let corners = app.island_corners(rect);
        // 每个终端窗格（含拆分后的子窗格）独立成一张岛屿卡片。
        paint_pane_island(frame, rect, corners, frame_bg, per_pixel_alpha, |frame| {
            frame.surface_clipped(rect, 0.0, pane_bg, rect);
            let pane_draw =
                draw_pane(app, frame, pane_id, rect, is_active_pane, pane_focused, &mut marks);
            if is_active_pane && pane_draw.ime_cursor.is_some() {
                app.ime.cursor = pane_draw.ime_cursor;
            }
            if let Some(button) = pane_draw.restart_hit {
                app.tabs_state.header_state.header_hits.push((button, HeaderHit::Restart));
            }
            let inline_card = pane_draw
                .inline_anchor
                .and_then(|anchor| draw_inline_agent_capsule(app, frame, rect, anchor));
            session_history::draw_session_history_rail(app, frame, pane_id, rect);
            if broadcasting {
                frame.rect_clipped(Rect::new(rect.x, rect.y, rect.w, 2.0), 0.0, p.warning, rect);
                let border = p.warning.alpha(0.45);
                frame.rect_clipped(
                    Rect::new(rect.x, rect.bottom() - 1.0, rect.w, 1.0),
                    0.0,
                    border,
                    rect,
                );
                frame.rect_clipped(Rect::new(rect.x, rect.y, 1.0, rect.h), 0.0, border, rect);
                frame.rect_clipped(
                    Rect::new(rect.right() - 1.0, rect.y, 1.0, rect.h),
                    0.0,
                    border,
                    rect,
                );
            }

            let flash_alpha = app.external_write_alpha(pane_id);
            let bell_alpha = app.bell_flash_alpha(pane_id);
            let locked = app.is_pane_locked(pane_id);
            let show_toolbar = next_toolbar_pane == Some(pane_id);
            let find_overlap = find_bar.is_some_and(|bar| {
                bar.right() > rect.right() - 160.0
                    && bar.x < rect.right()
                    && bar.y < rect.y + 44.0
                    && bar.bottom() > rect.y
            });
            if bell_alpha > 0.01 {
                frame.rect_clipped(rect, 0.0, p.accent.alpha(bell_alpha * 0.14), rect);
            }
            if flash_alpha > 0.01 {
                let edge = p.accent.alpha(flash_alpha);
                frame.rect_clipped(Rect::new(rect.x, rect.y, rect.w, 2.0), 0.0, edge, rect);
                frame.rect_clipped(
                    Rect::new(rect.x, rect.bottom() - 2.0, rect.w, 2.0),
                    0.0,
                    edge,
                    rect,
                );
                frame.rect_clipped(Rect::new(rect.x, rect.y, 2.0, rect.h), 0.0, edge, rect);
                frame.rect_clipped(
                    Rect::new(rect.right() - 2.0, rect.y, 2.0, rect.h),
                    0.0,
                    edge,
                    rect,
                );
            }
            let overlay_top = if find_overlap {
                rect.y + 44.0
            } else {
                rect.y + 8.0
            };
            let overlay_cy = overlay_top + (BUTTON_SMALL + 4.0) / 2.0;
            let mut badge_right = rect.right() - 10.0;
            let avoid_rect =
                inline_card.or_else(|| pane_focused.then_some(pane_draw.cursor_rect).flatten());
            let leaving_at = (!show_toolbar && !locked)
                .then(|| {
                    app.tabs_state.header_state.toolbar_leaving
                        .filter(|(pid, _)| *pid == pane_id)
                        .map(|(_, at)| at)
                })
                .flatten();
            let toolbar_anim = if show_toolbar || leaving_at.is_some() {
                let entered = show_toolbar
                    .then(|| {
                        app.tabs_state.header_state.toolbar_entered
                            .filter(|(pid, _)| *pid == pane_id)
                            .map(|(_, at)| at)
                    })
                    .flatten();
                if let Some((op, dy)) =
                    popup_frame_motion(entered, leaving_at, app.animations_enabled(), true)
                {
                    Some((true, show_toolbar, op, dy))
                } else {
                    app.tabs_state.header_state.toolbar_leaving = None;
                    None
                }
            } else if locked && rect.w >= 40.0 && rect.h >= 40.0 {
                Some((false, true, 1.0, 0.0))
            } else {
                None
            };
            if let Some((expanded, interactive, opacity, dy)) = toolbar_anim {
                let (can_split_right, can_split_down) = app.split_pane_availability(pane_id);
                if let Some(toolbar) = draw_pane_toolbar(
                    app,
                    frame,
                    p,
                    PaneToolbarSpec {
                        pane_rect: rect,
                        pane_id,
                        expanded,
                        interactive,
                        locked,
                        can_split_right,
                        can_split_down,
                        can_zoom: pane_count > 1,
                        is_zoomed: zoomed && is_active_pane,
                        bar_y: overlay_top,
                        opacity,
                        dy,
                        cursor_rect: avoid_rect,
                    },
                ) {
                    badge_right = toolbar.x - 8.0;
                } else if show_toolbar {
                    // 因与光标/行内输入条重叠被抑制时重置进入时间，待光标移开后重新平滑滑入。
                    app.tabs_state.header_state.toolbar_entered = None;
                }
            }
            if flash_alpha > 0.01 {
                let badge_h = 20.0;
                let text = tr("Agent 写入", "Agent Write");
                let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), text);
                let bw = (tw + 14.0).ceil();
                let badge = Rect::new(badge_right - bw, overlay_cy - badge_h / 2.0, bw, badge_h);
                let badge_bg = over(p.editor_bg.alpha(1.0), p.accent.alpha(0.24));
                frame.rect_clipped(badge, badge.h / 2.0, badge_bg, rect);
                ui_text_small(
                    frame,
                    app,
                    badge.x + 7.0,
                    badge,
                    text,
                    p.accent.alpha(1.0),
                    rect,
                );
            }
        });
    }
    marks.clear();
    app.runtime_caches.render_cache.scratch.marks = marks;
    pane_ids.clear();
    app.runtime_caches.render_cache.scratch.pane_ids = pane_ids;
}

/// 两个矩形是否有正面积重叠（用于检测浮动工具栏是否覆盖终端光标）。
fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

/// 单个终端窗格绘制后的几何与焦点反馈。
#[derive(Default)]
struct PaneDrawResult {
    ime_cursor: Option<Rect>,
    cursor_rect: Option<Rect>,
    restart_hit: Option<Rect>,
    inline_anchor: Option<Rect>,
}

/// 窗格右上角浮动工具栏与行内快捷指令浮动工具栏共用的胶囊内边距与按钮间距。
const FLOATING_TOOLBAR_PAD: f32 = 2.0;
const FLOATING_TOOLBAR_GAP: f32 = 2.0;

/// 绘制浮动胶囊工具栏底板（极轻微内浮阴影 + 与工具提示一致的 `draw_popup_border` 细边与不透明底色），
/// 供窗格右上角与行内快捷指令浮动工具栏共用。
fn draw_floating_toolbar_surface(frame: &mut Frame<'_>, p: &Palette, bar: Rect, clip: Rect) {
    let radius = bar.h / 2.0;
    let covered = frame.covered(bar, radius);
    frame.shadow(bar, radius, 2.5, 0.5, p.shadow.alpha(0.12), Some(covered));
    draw_popup_border(frame, p, bar, radius, covered);
    frame.rect_clipped(bar, radius, p.popup_bg.alpha(1.0), clip);
}

/// 窗格右上角浮动工具栏的渲染参数。
#[derive(Clone, Copy)]
struct PaneToolbarSpec {
    pane_rect: Rect,
    pane_id: u16,
    expanded: bool,
    interactive: bool,
    locked: bool,
    can_split_right: bool,
    can_split_down: bool,
    can_zoom: bool,
    is_zoomed: bool,
    bar_y: f32,
    opacity: f32,
    dy: f32,
    cursor_rect: Option<Rect>,
}

/// 在窗格右上角绘制复用弹出浮层样式（`draw_raised_surface`，实色不透明 + 柔影细边）的浮动工具栏：
/// - 若工具栏区域会覆盖当前可见的终端光标（含输入法组字区）或行内 `?` Agent 输入条，直接隐藏且不注册命中区；
/// - 悬停窗格时展示：关闭窗格（仅多窗格时显示）、放大/还原（仅多窗格时显示）、向右拆分、向下拆分、锁定/解锁；
/// - 未悬停但窗格处于锁定状态时，仅保留同风格的锁定状态按钮常驻提示。
fn draw_pane_toolbar(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    spec: PaneToolbarSpec,
) -> Option<Rect> {
    let PaneToolbarSpec {
        pane_rect,
        pane_id,
        expanded,
        interactive,
        locked,
        can_split_right,
        can_split_down,
        can_zoom,
        is_zoomed,
        bar_y,
        opacity,
        dy,
        cursor_rect,
    } = spec;
    let btn = BUTTON_SMALL;
    let mut items = Vec::with_capacity(5);
    if expanded {
        if can_zoom {
            items.push(HeaderHit::PaneClose(pane_id));
            items.push(HeaderHit::PaneZoom(pane_id));
        }
        items.push(HeaderHit::PaneSplitRight(pane_id));
        items.push(HeaderHit::PaneSplitDown(pane_id));
        items.push(HeaderHit::LockPane(pane_id));
    } else {
        items.push(HeaderHit::LockPane(pane_id));
    }
    let count = items.len() as f32;
    let bar_w = count * btn
        + (count - 1.0).max(0.0) * FLOATING_TOOLBAR_GAP
        + 2.0 * FLOATING_TOOLBAR_PAD;
    let bar_h = btn + 2.0 * FLOATING_TOOLBAR_PAD;
    let bar_x = pane_rect.right() - 8.0 - bar_w;
    let base_bar = Rect::new(bar_x, bar_y, bar_w, bar_h);
    if cursor_rect.is_some_and(|cursor| rects_overlap(base_bar, cursor)) {
        return None;
    }
    let bar = Rect::new(bar_x, (bar_y + dy).round(), bar_w, bar_h);
    frame.with_opacity(opacity, |frame| {
        draw_floating_toolbar_surface(frame, p, bar, pane_rect);

        for (idx, &hit_kind) in items.iter().enumerate() {
            let bx = bar.x + FLOATING_TOOLBAR_PAD + idx as f32 * (btn + FLOATING_TOOLBAR_GAP);
            let btn_rect = Rect::new(bx, bar.y + FLOATING_TOOLBAR_PAD, btn, btn);
            let hovered = interactive && app.tabs_state.header_state.hover_state.hover == Some(hit_kind);
            let active = matches!(hit_kind, HeaderHit::PaneZoom(_)) && is_zoomed;
            let disabled = match hit_kind {
                HeaderHit::PaneSplitRight(_) => !can_split_right,
                HeaderHit::PaneSplitDown(_) => !can_split_down,
                _ => false,
            };
            if matches!(hit_kind, HeaderHit::LockPane(_)) {
                draw_lock_button(frame, p, btn_rect, locked, hovered, pane_rect);
            } else {
                if !disabled {
                    draw_button(frame, p, btn_rect, pane_rect, hovered, active);
                }
                let color = if disabled {
                    p.text_dim
                } else if active {
                    p.accent
                } else if hovered && matches!(hit_kind, HeaderHit::PaneClose(_)) {
                    p.error
                } else if hovered {
                    p.text
                } else {
                    p.text_muted
                };
                let c = center(btn_rect);
                match hit_kind {
                    HeaderHit::PaneSplitRight(_) => {
                        icons::split_scaled(frame, c, 0.86, false, color, pane_rect);
                    }
                    HeaderHit::PaneSplitDown(_) => {
                        icons::split_scaled(frame, c, 0.86, true, color, pane_rect);
                    }
                    HeaderHit::PaneZoom(_) => {
                        if is_zoomed {
                            icons::shrink(frame, c, color, pane_rect);
                        } else {
                            icons::expand(frame, c, color, pane_rect);
                        }
                    }
                    HeaderHit::PaneClose(_) => {
                        icons::close(frame, c, 7.5, color, pane_rect);
                    }
                    _ => {}
                }
            }
            if interactive && !disabled {
                let hit_rect = btn_rect.intersect(pane_rect);
                if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
                    app.tabs_state.header_state.header_hits.push((hit_rect, hit_kind));
                }
            }
        }
    });
    Some(base_bar)
}

/// 绘制单个终端窗格，返回光标、重启按钮与行内 Agent 锚点信息。
fn draw_pane(
    app: &App,
    frame: &mut Frame<'_>,
    pane_id: u16,
    card: Rect,
    is_active_pane: bool,
    focused: bool,
    marks: &mut Vec<(usize, usize, Color)>,
) -> PaneDrawResult {
    let p = &*app.theme_state.palette;
    let Some(group) = app.tabs_state.tabs.get(app.tabs_state.active) else {
        return PaneDrawResult::default();
    };
    let Some(tab) = group.panes().find(|pane| pane.id == pane_id) else {
        return PaneDrawResult::default();
    };

    let (cell, lh) = (app.theme_state.metrics.terminal_cell, app.theme_state.fonts.terminal_line_height);
    let (ascent, descent) = (app.theme_state.metrics.terminal.ascent, app.theme_state.metrics.terminal.descent);
    let view = app.grid_rect_for(card);
    let colors = Colors {
        p,
        reverse: tab.modes.has(Modes::REVERSE),
        min: app.terminal_contrast(),
        bright: app.config.terminal_bold_is_bright == Some(true),
    };
    if colors.reverse {
        frame.rect_clipped(card, 0.0, colors.default_bg(), card);
    }

    let find = app.tabs_state.search_state.find.as_ref().filter(|f| f.tab == tab.id);
    let jumped = tab
        .jump
        .and_then(|id| tab.blocks.iter().find(|b| b.id == id));
    let hover_band = if is_active_pane { app.tabs_state.header_state.hover_state.hover_band } else { None };
    let band_clip = Rect::new(card.x, view.y, card.w, view.h);
    let (first, cut) = tab.viewport();
    let origin = view.y - cut * lh;
    enum PaneSelection {
        None,
        Rect(u64, u64, usize, usize),
        Range(crate::app::terminal::Point, crate::app::terminal::Point),
    }
    let selection = if let Some((l0, l1, c0, c1)) = app.rect_selection_bounds(tab) {
        PaneSelection::Rect(l0, l1, c0, c1)
    } else if let Some((from, to)) = tab.selection_range() {
        PaneSelection::Range(from, to)
    } else {
        PaneSelection::None
    };
    let sel_color = if focused {
        p.selection
    } else {
        p.selected_inactive
    };
    let count = tab.grid_rows() as u64 + 2;
    let mut cursor_y = None;
    marks.clear();

    if !tab.images.is_empty() {
        draw_images(frame, tab, view, view, (cell, lh), (first, origin), true);
    }

    for (r, view_row) in tab.rows_from(first, count).into_iter().enumerate() {
        let y = origin + r as f32 * lh;
        if y >= view.bottom() {
            break;
        }
        let row = Rect::new(view.x, y, view.w, lh);
        let (number, block_index) = match view_row {
            ViewRow::Line(number) => (number, tab.block_at(number)),
            ViewRow::Fold(block, hidden) => {
                draw_band(
                    app,
                    frame,
                    tab,
                    band_clip,
                    BandRow {
                        row: view_row,
                        block_index: Some(block),
                        at: row,
                        hover_band,
                    },
                );
                draw_fold(app, frame, row, (block, hidden), hover_band, view);
                continue;
            }
        };
        draw_band(
            app,
            frame,
            tab,
            band_clip,
            BandRow {
                row: view_row,
                block_index,
                at: row,
                hover_band,
            },
        );
        if number == tab.history.1 + u64::from(tab.cursor.row) {
            cursor_y = Some(y);
        }
        let Some(line) = tab.line(number) else {
            continue;
        };

        marks.clear();
        if jumped.is_some_and(|b| b.command == number) {
            marks.push((0, usize::from(tab.size.cols), p.current_line));
        }
        let selected_cols = match selection {
            PaneSelection::None => None,
            PaneSelection::Rect(l0, l1, c0, c1) => {
                (number >= l0 && number <= l1).then_some((c0, c1))
            }
            PaneSelection::Range(from, to) => {
                if number < from.line || number > to.line {
                    None
                } else {
                    let start = if number == from.line { from.col } else { 0 };
                    let end = if number == to.line { to.col } else { usize::MAX };
                    (start < end).then_some((start, end))
                }
            }
        };
        if let Some((start, end)) = selected_cols {
            marks.push((start, end.min(usize::from(tab.size.cols)), sel_color));
        }
        if let Some(find) = find {
            let first_idx = find.matches.partition_point(|(_, end)| end.line < number);
            let here = find.matches[first_idx..]
                .iter()
                .take_while(|(start, _)| start.line <= number);
            for (idx, &(start, end)) in (first_idx..).zip(here) {
                let color = if find.current == Some(idx) {
                    p.search_current
                } else {
                    p.search_match
                };
                let from = if start.line == number { start.col } else { 0 };
                let to = if end.line == number {
                    end.col
                } else {
                    usize::from(tab.size.cols)
                };
                marks.push((from, to, color));
            }
        }

        let baseline = baseline_in(row, ascent, descent);
        draw_line(app, frame, &colors, line, row, baseline, marks, view);

        // 按住 ⌘ 悬停在 OSC 8 或纯文本网址链接上时画强调色下划线（支持折行多段）。
        if let Some(link) = app.tabs_state.header_state.hover_state.hover_link.as_ref().filter(|l| l.tab == tab.id) {
            for &(line_no, start, end) in &link.spans {
                if line_no == number && end > start {
                    let under = Rect::new(
                        view.x + start as f32 * cell,
                        baseline + 2.0,
                        (end - start) as f32 * cell,
                        1.0,
                    );
                    frame.rect_clipped(under, 0.0, p.accent, view);
                }
            }
        }

        if let Some(block) = block_index.and_then(|i| tab.blocks.get(i))
            && block.command == number
        {
            draw_outcome(app, frame, block, line, row, view);
        }
        if let Some(hint_state) = app.tabs_state.header_state.hover_state.link_hints.as_ref().filter(|s| s.pane_id == tab.id) {
            for hint in &hint_state.hints {
                if hint.line_no == number && hint.label.starts_with(&hint_state.input) {
                    draw_link_hint_pill(app, frame, hint, view, y, cell, lh);
                }
            }
        }
    }

    if !tab.images.is_empty() {
        draw_images(frame, tab, view, view, (cell, lh), (first, origin), false);
    }

    // 吸顶命令行（滚动到某条命令的输出中时盖在顶部并带阴影）。
    if let Some(block) = tab.sticky() {
        draw_sticky(app, frame, tab, &colors, block, card, is_active_pane);
    }

    // 窗格顶部 2px OSC 7501 状态/进度条（分屏多 Agent 并行时直观识别状态）。
    if let Some(status) = &tab.status {
        let bar = match (status.state, status.progress) {
            (StatusState::Blocked, _) => Some((card.w, p.warning)),
            (StatusState::Error, _) => Some((card.w, p.error)),
            (_, Some(pct)) => Some((card.w * (f32::from(pct.min(100)) / 100.0), p.accent)),
            _ => None,
        };
        if let Some((w, color)) = bar
            && w > 0.5
        {
            frame.rect_clipped(Rect::new(card.x, card.y, w, 2.0), 0.0, color, card);
        }
    }

    // 查找匹配刻度（滚动条轨道上）。
    if let Some(find) = find {
        draw_find_marks(frame, app, tab, find, card, view);
    }

    // 右侧滚动条滑块（对齐 Winc：自动隐藏 + 悬停/按住拖动向内侧平滑加宽并加深颜色）。
    if let Some((track, thumb)) = app.scrollbar_thumb_for(tab, card) {
        draw_scrollbar_thumb(
            app,
            frame,
            thumb,
            ScrollbarSpec {
                target: crate::app::geometry::ScrollbarTarget::Terminal(pane_id),
                track,
                hit_right: card.right(),
                scroll: tab.scroll as f32 + tab.scroll_frac,
                max_scroll: tab.max_scroll() as f32,
                clip: card,
            },
        );
    }

    // `herdr-core` 启动中 / 断线重连中轻量顶部提示胶囊（避免空白窗格无反馈）。
    if tab.ended.is_none()
        && let Some((msg, is_lost)) = app.hc_pane_status_banner(pane_id)
    {
        let pill_h = 24.0;
        let max_w = (view.w - 16.0).max(80.0);
        let text = truncate_end(frame, msg, app.theme_state.fonts.ui_small, (max_w - 20.0).max(40.0));
        let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), &text);
        let pw = (tw + 20.0).min(max_w);
        let pill = Rect::new(
            (card.x + (card.w - pw) / 2.0).round(),
            (card.y + 8.0).round(),
            pw,
            pill_h,
        );
        draw_popup_surface(frame, p, pill, RADIUS_BAR);
        let fg = if is_lost { p.warning } else { p.text_muted };
        ui_text_small(frame, app, pill.x + 10.0, pill, &text, fg, pill);
    }

    // 终端已退出或断开时的底部提示 + 「重新启动」按钮。
    if tab.ended.is_some() || app.window_host.flags.crashed {
        if let Some(y) = cursor_y {
            let blank = tab
                .rows
                .get(usize::from(tab.cursor.row))
                .is_none_or(|line| line.trimmed().is_empty());
            let y = (y + if blank { 0.0 } else { lh }).min(view.bottom() - lh);
            let row = Rect::new(view.x, y, view.w, lh);
            let btn = draw_end_notice(app, frame, tab, row, view, is_active_pane);
            return PaneDrawResult {
                restart_hit: btn,
                ..PaneDrawResult::default()
            };
        }
        return PaneDrawResult::default();
    }

    // 光标与输入法组字。
    let Some(y) = cursor_y else {
        return PaneDrawResult::default();
    };
    let cursor = tab.cursor;
    let Some(line) = tab.rows.get(usize::from(cursor.row)) else {
        return PaneDrawResult::default();
    };
    let x = view.x + f32::from(cursor.col) * cell;
    let at = Rect::new(
        x,
        y,
        cell * width_at(line, usize::from(cursor.col)) as f32,
        lh,
    );
    let has_inline_agent = app
        .tabs_state.agent_panel.inline_agent
        .active
        .as_ref()
        .is_some_and(|p| p.pane_id == pane_id);
    if has_inline_agent {
        return PaneDrawResult {
            cursor_rect: Some(at),
            inline_anchor: Some(at),
            ..PaneDrawResult::default()
        };
    }
    let preedit = if focused {
        app.preedit_at(Focus::Terminal)
    } else {
        ""
    };
    let start = preedit_x(x, preedit, cell, view.right());
    let mut anchor = start;
    let cursor_rect = if !preedit.is_empty() {
        let baseline = baseline_in(at, ascent, descent);
        anchor = draw_preedit(app, frame, (start, y), baseline, view).unwrap_or(start);
        let left = start.min(x);
        let right = (anchor + cell).max(at.right());
        Some(Rect::new(left, y, (right - left).max(at.w), lh))
    } else if cursor.visible && tab.settle.is_none() {
        draw_cursor(app, frame, &colors, tab, at, focused, view);
        if focused && !app.settings.open && tab.ended.is_none() {
            app.note_blink_rect(at);
        }
        Some(at)
    } else {
        None
    };
    let ime = focused.then(|| Rect::new(anchor.max(view.x), y, cell, lh));
    PaneDrawResult {
        ime_cursor: ime,
        cursor_rect,
        restart_hit: None,
        inline_anchor: None,
    }
}

/// 在终端光标原位以纯 TUI 行内样式绘制 `?` / `？` Agent 快捷指令输入区（无弹窗外框，零逐帧 `format!()` 堆分配），
/// 返回其占据的矩形区域（供右上角浮动工具栏避让）。
fn draw_inline_agent_capsule(
    app: &mut App,
    frame: &mut Frame<'_>,
    pane_rect: Rect,
    cursor_rect: Rect,
) -> Option<Rect> {
    let mut prompt = app.tabs_state.agent_panel.inline_agent.active.take()?;
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;

    let pad = 6.0;
    let line_h = cursor_rect.h.max(20.0);
    let min_w = 160.0_f32.min((pane_rect.w - pad * 2.0).max(100.0));
    let right_space = pane_rect.right() - pad - cursor_rect.x;
    let (cx, cw) = if right_space >= min_w {
        (cursor_rect.x.max(pane_rect.x + pad), right_space)
    } else {
        let w = (pane_rect.w - pad * 2.0).max(min_w);
        (pane_rect.x + pad, w)
    };
    let cy = cursor_rect
        .y
        .round()
        .clamp(pane_rect.y + 2.0, (pane_rect.bottom() - line_h - 2.0).max(pane_rect.y + 2.0));
    let card = Rect::new(cx.round(), cy, cw.round(), line_h);

    let focused = app.window_host.flags.focused && app.focus == Focus::InlineAgent;
    // 纯 TUI 样式：贴合终端色相但保持实色不透明（不透出底层文字与窗外背景）。
    frame.rect_clipped(card, 0.0, p.editor_bg.alpha(1.0), pane_rect);

    let push_inline_hit = |hits: &mut Vec<(Rect, HeaderHit)>, rect: Rect, kind: HeaderHit| {
        let hit = rect.intersect(pane_rect);
        if hit.w > 0.0 && hit.h > 0.0 {
            hits.push((hit, kind));
        }
    };

    let mut bounds = card;
    if let Some(target) = prompt.target_agent.as_ref() {
        // 将 Agent 图标与「↩ / +」会话切换合并为一枚浮动胶囊工具栏，复用窗格浮动工具栏同款
        // `draw_raised_surface` + `draw_button` 外观与间距。
        let btn_h = (card.h - 2.0 * FLOATING_TOOLBAR_PAD).clamp(14.0, BUTTON_SMALL);
        let bar_h = btn_h + 2.0 * FLOATING_TOOLBAR_PAD;
        let bar_y = (card.y + (card.h - bar_h) * 0.5)
            .round()
            .clamp(pane_rect.y + 1.0, (pane_rect.bottom() - bar_h - 1.0).max(pane_rect.y + 1.0));
        let icon_size = 13.0_f32.min((btn_h - 2.0).max(10.0));
        let agent_btn_w = if prompt.attach_error_ctx {
            (icon_size + 11.0).ceil().max(btn_h)
        } else {
            btn_h
        };
        let toggle_tag = if prompt.continue_session { "↩" } else { "+" };
        let toggle_btn_w = if prompt.continue_available {
            let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), toggle_tag);
            (tw + 6.0).ceil().max(btn_h)
        } else {
            0.0
        };
        let bar_w = 2.0 * FLOATING_TOOLBAR_PAD
            + agent_btn_w
            + if prompt.continue_available {
                FLOATING_TOOLBAR_GAP + toggle_btn_w
            } else {
                0.0
            };
        let bar = Rect::new(card.x, bar_y, bar_w, bar_h);
        let top = bounds.y.min(bar.y);
        let bottom = bounds.bottom().max(bar.bottom());
        bounds = Rect::new(bounds.x, top, bounds.w, bottom - top);

        draw_floating_toolbar_surface(frame, p, bar, pane_rect);

        // 1. Agent 图标按钮（点击或按 Tab 切换；附带失败上下文时右侧带琥珀色小圆点）。
        let badge = Rect::new(
            bar.x + FLOATING_TOOLBAR_PAD,
            bar.y + FLOATING_TOOLBAR_PAD,
            agent_btn_w,
            btn_h,
        );
        draw_button(
            frame,
            p,
            badge,
            pane_rect,
            app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::InlineAgentCycle),
            false,
        );
        let icon_x = if prompt.attach_error_ctx {
            badge.x + 3.0
        } else {
            badge.x + (badge.w - icon_size) * 0.5
        };
        let icon_rect = Rect::new(
            icon_x,
            badge.y + (badge.h - icon_size) * 0.5,
            icon_size,
            icon_size,
        );
        match target {
            crate::app::inline_agent::InlineAgentTarget::Builtin(kind) => {
                agent_icons::draw(frame, *kind, icon_rect, p.text, pane_rect);
            }
            crate::app::inline_agent::InlineAgentTarget::Custom(name) => {
                agent_icons::draw_custom_badge(frame, app, name, icon_rect, p.accent, p.text, pane_rect);
            }
        }
        if prompt.attach_error_ctx {
            let dot_r = 2.0;
            let dot = Rect::new(
                badge.right() - dot_r * 2.0 - 3.0,
                badge.y + (badge.h - dot_r * 2.0) * 0.5,
                dot_r * 2.0,
                dot_r * 2.0,
            );
            frame.rect_clipped(dot, dot_r, p.warning, pane_rect);
        }
        push_inline_hit(&mut app.tabs_state.header_state.header_hits, badge, HeaderHit::InlineAgentCycle);

        // 2. 会话切换按钮（当前 Agent 支持无交互续接且无附加参数冲突时常显单色「↩ / +」）。
        if prompt.continue_available {
            let pill = Rect::new(
                badge.right() + FLOATING_TOOLBAR_GAP,
                bar.y + FLOATING_TOOLBAR_PAD,
                toggle_btn_w,
                btn_h,
            );
            let toggle_hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::InlineAgentContinue);
            draw_button(frame, p, pill, pane_rect, toggle_hovered, false);
            let toggle_fg = if prompt.continue_session {
                p.accent
            } else if toggle_hovered {
                p.text
            } else {
                p.text_muted
            };
            if let Some(hit) = draw_text_button(
                app,
                frame,
                TextButton {
                    rect: pill,
                    text: toggle_tag,
                    radius: RADIUS_ROW,
                    bg: None,
                    fg: toggle_fg,
                },
                pane_rect,
            ) {
                push_inline_hit(&mut app.tabs_state.header_state.header_hits, hit, HeaderHit::InlineAgentContinue);
            }
        }

        // 远端 SSH/容器窗格时在浮动工具栏旁以 TUI 文字样式标注「远端」。
        let mut field_x = bar.right() + 6.0;
        if prompt.is_remote {
            let remote_label = tr("远程", "Remote");
            let end = ui_text_small(frame, app, field_x, card, remote_label, p.accent, card);
            field_x = end + 6.0;
        }

        // 行内输入区：直接绘制在终端行上，复用 `app.runtime_caches.render_cache.scratch.text` 零分配占位提示。
        let field_rect = Rect::new(
            field_x,
            card.y,
            (card.right() - 4.0 - field_x).max(0.0),
            card.h,
        );
        if field_rect.w > 4.0 {
            let mut placeholder = std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
            placeholder.clear();
            placeholder.push_str(tr("告诉 ", "Tell "));
            placeholder.push_str(target.display_name());
            placeholder.push_str(tr(" 要做什么…", " what to do…"));
            let caret = draw_bar_field(app, frame, field_rect, &mut prompt.field, &placeholder, focused);
            *app.runtime_caches.render_cache.scratch.text.borrow_mut() = placeholder;
            if caret.is_some() {
                app.ime.cursor = caret;
            }
            push_inline_hit(&mut app.tabs_state.header_state.header_hits, field_rect, HeaderHit::InlineAgentField);
        }
    } else if app.runtime_caches.probes.agents_probe_started_at.is_some() {
        // 首次按需异步检测本机已安装 Agent 进行中：在左侧绘制转菊花，探测完成后自动切换为输入框。
        icons::spinner(
            frame,
            (card.x + 11.0, card.y + card.h * 0.5),
            4.5,
            spinner_turn(app),
            p.accent,
            card,
        );
        let label = tr("正在检测已安装的 AI Agent…", "Detecting installed AI Agents…");
        let text_rect = Rect::new(card.x + 21.0, card.y, (card.w - 25.0).max(40.0), card.h);
        let shown = truncate_end(frame, label, app.theme_state.fonts.ui_small, text_rect.w.max(20.0));
        ui_text_small(frame, app, text_rect.x, text_rect, &shown, p.text_muted, card);
    } else {
        // 本机未检测到任何已安装 Agent：纯提示行（Agent 需由用户自行安装）。
        let dot = Rect::new(card.x + 8.0, card.y + (card.h - 5.0) * 0.5, 5.0, 5.0);
        frame.rect_clipped(dot, 2.5, p.warning, card);
        let label = tr("未检测到已安装的 AI Agent", "No installed AI Agents detected");
        let text_rect = Rect::new(card.x + 16.0, card.y, (card.w - 20.0).max(40.0), card.h);
        let shown = truncate_end(frame, label, app.theme_state.fonts.ui_small, text_rect.w.max(20.0));
        ui_text_small(frame, app, text_rect.x, text_rect, &shown, p.text_muted, card);
    }

    push_inline_hit(&mut app.tabs_state.header_state.header_hits, bounds, HeaderHit::InlineAgentCard);
    app.tabs_state.agent_panel.inline_agent.active = Some(prompt);
    Some(bounds)
}

/// 命令块色带颜色（与 Winc 一致）。
fn band_color(p: &Palette, block: &Block) -> Option<Color> {
    block.output?;
    Some(match block.exit {
        _ if block.running() => p.text_dim,
        Some(0) => p.git_added.alpha(SUCCESS_BAND_ALPHA),
        Some(_) => p.error,
        None => p.text_dim,
    })
}

/// 键盘 Hint 模式（`⇧⌘U`）在可见链接/文件路径起始格绘制的高对比度标签胶囊。
fn draw_link_hint_pill(
    app: &App,
    frame: &mut Frame<'_>,
    hint: &crate::app::LinkHint,
    view: Rect,
    row_y: f32,
    cell: f32,
    lh: f32,
) {
    let p = &*app.theme_state.palette;
    let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), &hint.label);
    let pw = (tw + 8.0).max(cell * hint.label.len() as f32 + 4.0);
    let ph = (lh - 2.0).max(14.0);
    let px = (view.x + hint.start_col as f32 * cell)
        .min(view.right() - pw)
        .max(view.x)
        .round();
    let py = (row_y + (lh - ph) * 0.5).round();
    let pill = Rect::new(px, py, pw, ph);
    frame.rect_clipped(pill, 4.0, p.accent, view);
    let tx = (pill.x + (pill.w - tw) * 0.5).round();
    ui_text_small(frame, app, tx, pill, &hint.label, p.editor_bg, view);
}

/// 命令块左侧色带单行参数。
#[derive(Clone, Copy)]
struct BandRow {
    row: ViewRow,
    block_index: Option<usize>,
    at: Rect,
    hover_band: Option<usize>,
}

/// 命令块左侧色带。
fn draw_band(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    card: Rect,
    band: BandRow,
) {
    let BandRow {
        row,
        block_index,
        at,
        hover_band,
    } = band;
    let index = match row {
        ViewRow::Fold(block, _) => Some(block),
        ViewRow::Line(_) => block_index,
    };
    let Some(block) = index.and_then(|i| tab.blocks.get(i)) else {
        return;
    };
    let Some(color) = band_color(&app.theme_state.palette, block) else {
        return;
    };
    let line = row.line(tab);
    let last = match row {
        ViewRow::Fold(..) => true,
        ViewRow::Line(l) => l + 1 == tab.block_end(block),
    };
    let top = if line == block.prompt { 2.0 } else { 0.0 };
    let bottom = if last { 2.0 } else { 0.0 };
    let lit = index.is_some() && index == hover_band;
    let (w, color) = if lit {
        (MARK_W + 1.0, color.alpha(1.0))
    } else {
        (MARK_W, color)
    };
    let bar = Rect::new(card.x + BAND_X, at.y + top, w, (at.h - top - bottom).max(0.0));
    frame.rect_clipped(bar, 0.0, color, card);
}

/// 折叠行胶囊：「⋯ 1 284 行」（与 Winc 三段间距排版一致）。
fn draw_fold(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
    (block, hidden): (usize, u64),
    hover_band: Option<usize>,
    clip: Rect,
) {
    let p = &*app.theme_state.palette;
    let lit = hover_band == Some(block);
    let (fill, color) = if lit {
        (p.selected, p.text)
    } else {
        (p.hover, p.text_muted)
    };
    let count = group_digits(hidden);
    let parts = ["⋯", count.as_str(), tr("行", "lines")];
    let gaps = [6.0, 3.0, 0.0];
    let widths = parts.map(|part| frame.measure(Font::ui(app.theme_state.fonts.ui), part));
    let pad = 8.0;
    let w = pad * 2.0 + widths.iter().sum::<f32>() + gaps.iter().sum::<f32>();
    let pill = Rect::new(row.x, row.y + 2.0, w, (row.h - 4.0).max(1.0));
    frame.rect_clipped(pill, RADIUS_ROW, fill, clip);
    let mut x = row.x + pad;
    for ((part, width), gap) in parts.iter().zip(widths).zip(gaps) {
        ui_text(frame, app, x, row, part, color, clip);
        x += width + gap;
    }
}

/// 数字按三位一组用空格分开：`1 284`。
fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// 命令行右端结果与耗时：`✓ 12.4 s`、`✗ 1  0.8 s`（与 Winc 一致）。
fn draw_outcome(
    app: &App,
    frame: &mut Frame<'_>,
    block: &Block,
    line: &Line,
    row: Rect,
    clip: Rect,
) {
    let p = &*app.theme_state.palette;
    let Some(exit) = block.exit.filter(|_| block.output.is_some()) else {
        return;
    };
    let duration = block
        .duration
        .filter(|&ms| ms >= MIN_SHOWN_DURATION)
        .map(format_duration);
    if exit == 0 && block.duration.is_none_or(|d| d < 1000) {
        return;
    }
    let code = (exit != 0).then(|| exit.to_string());
    let measure = |frame: &mut Frame<'_>, s: &str| frame.measure(Font::ui(app.theme_state.fonts.ui), s);
    let icon = 10.0;
    let code_w = code.as_deref().map_or(0.0, |c| measure(frame, c) + 4.0);
    let time_w = duration.as_deref().map_or(0.0, |d| measure(frame, d) + 8.0);
    let w = icon + code_w + time_w;
    let x = row.right() - w - 4.0;
    let used =
        cells(line.trimmed()).map(|(_, w)| w).sum::<usize>() as f32 * app.theme_state.metrics.terminal_cell;
    if row.x + used + 2.0 * app.theme_state.metrics.terminal_cell > x {
        return;
    }
    let icon_center = (x + icon / 2.0, row.y + row.h / 2.0);
    let color = if exit == 0 { p.git_added } else { p.error };
    if exit == 0 {
        icons::check(frame, icon_center, 8.0, color, clip);
    } else {
        icons::close(frame, icon_center, 6.0, color, clip);
    }
    let mut tx = x + icon + 4.0;
    if let Some(code) = &code {
        ui_text(frame, app, tx, row, code, color, clip);
        tx += code_w;
    }
    if let Some(duration) = &duration {
        ui_text(frame, app, tx + 4.0, row, duration, p.text_dim, clip);
    }
}

/// 吸顶命令行：带 6px 下阴影与左侧色带，悬停时亮起，点击跳回该命令顶部（与 Winc 一致）。
fn draw_sticky(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    colors: &Colors<'_>,
    index: usize,
    card: Rect,
    is_active_pane: bool,
) {
    let p = &*app.theme_state.palette;
    let view = app.grid_rect_for(card);
    let lh = app.theme_state.fonts.terminal_line_height;
    let block = &tab.blocks[index];
    let band = app.sticky_band_for(card);
    let covered = frame.covered(band, 0.0);
    let content = Rect::new(card.x, band.y, card.w, card.bottom() - band.y);
    frame.within(content, |frame| {
        frame.shadow(band, 0.0, 6.0, 0.0, p.shadow, Some(covered));
    });
    frame.surface_clipped(band, 0.0, colors.default_bg(), card);
    let row = Rect::new(view.x, band.bottom() - lh, view.w, lh);
    let clip = Rect::new(view.x, band.y, view.w, band.h);
    if is_active_pane && app.tabs_state.header_state.hover_state.hover_sticky {
        let hover = Rect::new(view.x - 4.0, row.y, view.w + 4.0, lh);
        frame.rect_clipped(hover, RADIUS_ROW, p.hover, band);
    }
    if let Some(color) = band_color(p, block) {
        let bar = Rect::new(card.x + BAND_X, row.y + 2.0, MARK_W, (lh - 4.0).max(0.0));
        frame.rect_clipped(bar, 0.0, color, band);
    }
    let baseline = baseline_in(
        row,
        app.theme_state.metrics.terminal.ascent,
        app.theme_state.metrics.terminal.descent,
    );
    match tab.sticky_line(index) {
        Some(line) => {
            draw_line(app, frame, colors, line, row, baseline, &[], clip);
            draw_outcome(app, frame, block, line, row, clip);
        }
        None => {
            let mut text = app.runtime_caches.render_cache.scratch.text.borrow_mut();
            text.clear();
            text.push_str("$ ");
            text.push_str(&block.text);
            ui_text(frame, app, view.x, row, &text, p.text_muted, clip);
        }
    }
}

/// 终端结束提示与「重新启动」按钮（含回车键图标，与 Winc 一致）。
fn draw_end_notice(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    row: Rect,
    clip: Rect,
    is_active_pane: bool,
) -> Option<Rect> {
    let p = &*app.theme_state.palette;
    let (note, color) = if app.window_host.flags.crashed {
        (tr("终端辅助进程已退出", "Terminal helper exited").to_owned(), p.error)
    } else {
        match tab.ended? {
            TabEnd::Exited(code) => (crate::i18n::tr_fmt!("进程已退出（退出码 {code}）", "Process exited (code {code})"), p.text_dim),
            TabEnd::Disconnected => (tr("终端连接已断开", "Terminal disconnected").to_owned(), p.error),
        }
    };
    frame.surface_clipped(row, 0.0, app.pane_surface_bg(p.editor_bg), clip);
    let label = tr("重新启动", "Restart");
    let label_w = frame.measure(Font::ui(app.theme_state.fonts.ui), label);
    let btn_w = label_w + RESTART_ICON + 12.0;
    let note_max_w = (row.w - btn_w - 14.0).max(0.0);
    let shown_note = truncate_end(frame, &note, app.theme_state.fonts.ui, note_max_w);
    let note_w = if note_max_w > 12.0 {
        ui_text(frame, app, row.x, row, &shown_note, color, clip);
        frame.measure(Font::ui(app.theme_state.fonts.ui), &shown_note) + 10.0
    } else {
        0.0
    };
    let button = Rect::new(
        (row.x + note_w).min((row.right() - btn_w).max(row.x)),
        row.y,
        btn_w.min(row.w),
        row.h,
    );
    let hovered = is_active_pane && app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::Restart);
    let fill = if hovered { p.hover } else { p.tab_fill };
    frame.rect_clipped(button, RADIUS_ROW, fill, clip);
    let icon = (
        button.x + 6.0 + icons::RETURN_KEY_WIDTH / 2.0,
        button.y + button.h / 2.0,
    );
    icons::return_key(frame, icon, p.text, clip);
    ui_text(frame, app, button.x + 6.0 + RESTART_ICON, row, label, p.text, button.intersect(clip));
    let hit = button.intersect(clip);
    (is_active_pane && hit.w > 0.0 && hit.h > 0.0).then_some(hit)
}


#[cfg(test)]
mod tests {
    use super::FindMarkLayout;

    #[test]
    fn find_mark_layout_without_folds() {
        let layout = FindMarkLayout::from_parts(10, 40, Vec::new());
        assert_eq!(layout.display_len, 30);
        assert_eq!(layout.display_of(5), 0);
        assert_eq!(layout.display_of(10), 0);
        assert_eq!(layout.display_of(25), 15);
    }

    #[test]
    fn find_mark_layout_with_multiple_folds() {
        // Range [0, 30), folds: [5, 10) hides 4 lines, [15, 21) hides 5 lines.
        let layout = FindMarkLayout::from_parts(0, 30, vec![(5, 10), (15, 21)]);
        assert_eq!(layout.display_len, 21);
        assert_eq!(layout.display_of(4), 4);
        // Lines inside [5, 10) collapse onto display row 5.
        assert_eq!(layout.display_of(5), 5);
        assert_eq!(layout.display_of(7), 5);
        assert_eq!(layout.display_of(9), 5);
        // Line 10 is right after the first fold: 10 - 4 = 6.
        assert_eq!(layout.display_of(10), 6);
        assert_eq!(layout.display_of(14), 10);
        // Lines inside [15, 21) collapse onto display row 11.
        assert_eq!(layout.display_of(15), 11);
        assert_eq!(layout.display_of(20), 11);
        // Line 21 is right after the second fold: 21 - 4 - 5 = 12.
        assert_eq!(layout.display_of(21), 12);
        assert_eq!(layout.display_of(29), 20);
    }

    #[test]
    fn rects_overlap_detects_intersection_and_ignores_touching_edges() {
        use cpui_render::Rect;
        let bar = Rect::new(100.0, 8.0, 120.0, 26.0);
        assert!(super::rects_overlap(bar, Rect::new(110.0, 10.0, 8.0, 18.0)));
        assert!(!super::rects_overlap(bar, Rect::new(92.0, 10.0, 8.0, 18.0)));
        assert!(!super::rects_overlap(bar, Rect::new(110.0, 34.0, 8.0, 18.0)));
    }
}
