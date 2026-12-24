//! 终端顶部标题栏、标签页与统一 Agent 状态图标绘制。

use super::*;

/// 无 Agent 图标的普通终端标签左侧状态圆点直径（对齐 Winc `TAB_DOT`）。
const TAB_DOT: f32 = 6.0;
/// 普通标签文字基准左起点（无前置状态点）。
const TAB_TEXT_LEFT: f32 = 12.0;
/// 普通标签带左侧状态点时的额外预留宽度（左缘 10 + 直径 6 + 间距 6 - 基准 12 = 10）。
const TAB_DOT_EXTRA_W: f32 = 10.0;

/// 顶栏：最左侧固定边栏开关按钮（对齐 Winc）、中间自适应胶囊标签栏（横向滚动、状态点、
/// 圆底关闭按钮、内联重命名）紧跟「+」新建按钮，右侧依次排列「新建 Agent」「连接至…」与「显示所有命令」按钮。
pub(super) fn draw_header(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let width = app.window_host.window_geometry.window_size.0;
    let full_header = Rect::new(0.0, 0.0, width, HEADER_HEIGHT);
    let header = app.header_rect();
    let y = ISLAND_MARGIN + (TOP_BAR - TAB_PILL_HEIGHT) / 2.0;
    let button_y = ISLAND_MARGIN + (TOP_BAR - BUTTON) / 2.0;
    let sidebar_btn = app.sidebar_button_rect();
    let bar_gap = crate::theme::TAB_GAP;
    // 边栏收起/展开动画期间 `header.x` 会滑过红绿灯与边栏按钮区域，始终以 `sidebar_btn.right() + bar_gap`
    // 作为标签栏左边界下限，避免动画中段标签页闪现到红绿灯下方。
    let left = header.x.max(sidebar_btn.right() + bar_gap);

    #[cfg(not(target_os = "macos"))]
    let (fullscreen, maximized) = app
        .window_host
        .window
        .as_ref()
        .map_or((false, false), |w| (w.fullscreen().is_some(), w.is_maximized()));
    #[cfg(not(target_os = "macos"))]
    let right_controls_w = if fullscreen {
        0.0
    } else {
        crate::linux_chrome::WindowControls::group_width(
            app.window_host.platform_state.window_controls.right.len(),
        )
    };
    #[cfg(target_os = "macos")]
    let right_controls_w = 0.0;

    let commands_right = header.right()
        - BUTTONS_END
        - if right_controls_w > 0.0 {
            right_controls_w + bar_gap
        } else {
            0.0
        };
    let commands = Rect::new(commands_right - BUTTON, button_y, BUTTON, BUTTON);
    let connect = Rect::new(commands.x - bar_gap - BUTTON, button_y, BUTTON, BUTTON);
    let new_agent = Rect::new(connect.x - bar_gap - BUTTON, button_y, BUTTON, BUTTON);
    let broadcast_pill = app.active_tab_broadcast().map(|total| {
        let text = crate::i18n::tr_fmt!("广播 {total}", "Broadcast {total}");
        let tw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), &text);
        let pw = (tw + 14.0).ceil();
        let rect = Rect::new(new_agent.x - bar_gap - pw, button_y, pw, BUTTON);
        (rect, text)
    });
    let right_edge = broadcast_pill.as_ref().map_or(new_agent.x, |(r, _)| r.x);
    let room = (right_edge - bar_gap - BUTTON - bar_gap - left).max(0.0);
    let area = Rect::new(left, header.y, room, header.h).intersect(header);
    app.tabs_state.header_state.tab_area = area;

    let mut hits = std::mem::take(&mut app.tabs_state.header_state.header_hits);
    hits.clear();
    let new_x = draw_header_tabs(app, frame, area, y, &mut hits);

    if let Some((pill, text)) = broadcast_pill {
        let hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::BroadcastInput);
        let fill = if hovered { p.warning } else { p.warning.alpha(0.24) };
        let fg = if hovered { p.editor_bg } else { p.warning };
        frame.rect_clipped(pill, pill.h / 2.0, fill, header);
        ui_text_small(frame, app, pill.x + 7.0, pill, &text, fg, header);
        hits.push((pill, HeaderHit::BroadcastInput));
    }

    let new = Rect::new(new_x, button_y, BUTTON, BUTTON);
    draw_header_icon_button(
        app,
        frame,
        HeaderIconBtn {
            rect: new,
            clip: header,
            hit: HeaderHit::New,
            loading: false,
            active: false,
        },
        &mut hits,
        |f, c, col, clip| {
            icons::plus(f, c, 9.0, col, clip);
        },
    );

    let new_agent_loading =
        app.runtime_caches.probes.pending_new_agent_tab_menu.is_some() && app.runtime_caches.probes.agents_probe_started_at.is_some();
    draw_header_icon_button(
        app,
        frame,
        HeaderIconBtn {
            rect: new_agent,
            clip: header,
            hit: HeaderHit::NewAgentTab,
            loading: new_agent_loading,
            active: false,
        },
        &mut hits,
        icons::sparkle,
    );

    draw_header_icon_button(
        app,
        frame,
        HeaderIconBtn {
            rect: connect,
            clip: header,
            hit: HeaderHit::ConnectMenu,
            loading: app.runtime_caches.probes.pending_connect_menu.is_some(),
            active: false,
        },
        &mut hits,
        icons::remote,
    );

    draw_header_icon_button(
        app,
        frame,
        HeaderIconBtn {
            rect: commands,
            clip: header,
            hit: HeaderHit::ShowCommands,
            loading: false,
            active: app.tabs_state.search_state.command_palette.is_some(),
        },
        &mut hits,
        |f, c, col, clip| icons::stroke(f, icons::Icon::Zap, c, col, clip),
    );

    draw_header_icon_button(
        app,
        frame,
        HeaderIconBtn {
            rect: sidebar_btn,
            clip: full_header,
            hit: HeaderHit::AgentPanel,
            loading: false,
            active: false,
        },
        &mut hits,
        |f, c, col, clip| icons::sidebar(f, c, app.tabs_state.agent_panel.open, col, clip),
    );

    #[cfg(not(target_os = "macos"))]
    if !fullscreen {
        let controls = &app.window_host.platform_state.window_controls;
        let mut lx = ISLAND_MARGIN + 6.0;
        for &ctrl in &controls.left {
            let rect = Rect::new(lx, button_y, BUTTON, BUTTON);
            let hovered = app.tabs_state.header_state.hover_state.hover
                == Some(HeaderHit::WinControl(ctrl));
            draw_window_control_button(frame, p, rect, full_header, ctrl, hovered, maximized);
            hits.push((rect, HeaderHit::WinControl(ctrl)));
            lx += BUTTON + bar_gap;
        }
        let mut rx = commands_right + bar_gap;
        for &ctrl in &controls.right {
            let rect = Rect::new(rx, button_y, BUTTON, BUTTON);
            let hovered = app.tabs_state.header_state.hover_state.hover
                == Some(HeaderHit::WinControl(ctrl));
            draw_window_control_button(frame, p, rect, header, ctrl, hovered, maximized);
            hits.push((rect, HeaderHit::WinControl(ctrl)));
            rx += BUTTON + bar_gap;
        }
    }

    app.tabs_state.header_state.header_hits = hits;
}

/// 顶栏图标按钮的布局与状态参数。
#[derive(Clone, Copy)]
struct HeaderIconBtn {
    rect: Rect,
    clip: Rect,
    hit: HeaderHit,
    loading: bool,
    active: bool,
}

/// 绘制顶栏单个图标按钮（统一处理悬停态、激活态、异步探测转菊花与点击命中区域登记）。
fn draw_header_icon_button(
    app: &App,
    frame: &mut Frame<'_>,
    btn: HeaderIconBtn,
    hits: &mut Vec<(Rect, HeaderHit)>,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let HeaderIconBtn {
        rect,
        clip,
        hit,
        loading,
        active,
    } = btn;
    let p = &app.theme_state.palette;
    let hovered = app.tabs_state.header_state.hover_state.hover == Some(hit);
    draw_button(frame, p, rect, clip, hovered, active);
    if loading {
        icons::spinner(frame, center(rect), 5.5, super::spinner_turn(app), p.accent, clip);
    } else {
        let color = if hovered || active { p.text } else { p.text_muted };
        draw_icon(frame, center(rect), color, clip);
    }
    hits.push((rect, hit));
}

/// 绘制横向标签列表：按名称自适应宽度（[`fit_named_tabs`]）、超出时横向滚动与两端渐隐。
/// 返回「+」新建按钮的左沿 x 坐标。
pub(super) fn draw_header_tabs(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    hits: &mut Vec<(Rect, HeaderHit)>,
) -> f32 {
    const TRACK_PAD: f32 = 2.0;
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let n = app.tabs_state.tabs.len();
    app.tabs_state.header_state.tab_rects.clear();
    if n == 0 {
        app.tabs_state.header_state.tab_scroll = 0.0;
        app.tabs_state.header_state.tab_max_scroll = 0.0;
        return area.x;
    }

    app.sync_agent_snapshots();
    let inner_room = (area.w - 2.0 * TRACK_PAD).max(0.0);
    let ui_size = app.theme_state.fonts.ui;
    // 每个标签按名字宽度 + 左右留白/关闭按钮（46px）算期望宽度；命中 Agent 图标时按并排外圈徽标数预留空间。
    let mut names = std::mem::take(&mut app.runtime_caches.render_cache.scratch.tab_names);
    names.clear();
    names.extend(app.tabs_state.tabs.iter().map(|tab| {
        let header_meta = app.tab_header_meta(tab.id);
        let badge_count = header_meta.map_or(0, |m| m.agent_badges.len());
        let icon_extra = if badge_count > 0 {
            14.0 + (badge_count.saturating_sub(1)) as f32 * TAB_AGENT_STEP
        } else {
            let has_leading_dot = header_meta
                .and_then(|m| m.visual_state)
                .is_some_and(|vs| crate::app::agent_panel::agent_state_dot_color(p, vs).is_some())
                || tab.group_mark().is_some();
            if has_leading_dot { TAB_DOT_EXTRA_W } else { 0.0 }
        };
        let label = match app.tabs_state.search_state.rename.as_deref() {
            Some((id, field)) if *id == tab.id => field.text(),
            _ => tab_display_heading(app, tab),
        };
        (measure_cached(app, frame, ui_size, label) + 46.0 + icon_extra).ceil()
    }));
    let widths = fit_named_tabs(&names, inner_room);
    app.runtime_caches.render_cache.scratch.tab_names = names;
    let total: f32 =
        widths.iter().sum::<f32>() + TAB_GAP * n.saturating_sub(1) as f32;
    let max_scroll = (total - inner_room).max(0.0);
    app.tabs_state.header_state.tab_max_scroll = max_scroll;
    app.tabs_state.header_state.tab_scroll = app.tabs_state.header_state.tab_scroll.clamp(0.0, max_scroll);

    // 正在看的标签滚入可视范围。
    let mut active_x = 0.0;
    for w in &widths[..app.tabs_state.active.min(n)] {
        active_x += *w + TAB_GAP;
    }
    let active_w = widths.get(app.tabs_state.active).copied().unwrap_or(0.0);
    if active_x < app.tabs_state.header_state.tab_scroll {
        app.tabs_state.header_state.tab_scroll = active_x;
    } else if active_x + active_w > app.tabs_state.header_state.tab_scroll + inner_room {
        app.tabs_state.header_state.tab_scroll = (active_x + active_w - inner_room).clamp(0.0, max_scroll);
    }

    // 紧凑标签轨道：逐像素透明模式下改用半透明轨道，让未激活标签随外框一起透出毛玻璃，仅激活标签保持不透明凸起。
    let transparent_chrome = app.per_pixel_transparent();
    let track_bg = if transparent_chrome {
        p.hover
    } else {
        tab_track_bg(p)
    };
    let fade_bg = if transparent_chrome {
        app.chrome_frame_bg()
    } else {
        track_bg
    };
    let track_w = (total + 2.0 * TRACK_PAD).min(area.w);
    let track = Rect::new(area.x, y - TRACK_PAD, track_w, TAB_PILL_HEIGHT + 2.0 * TRACK_PAD);
    if track.w > 0.0 {
        frame.rect_clipped(track, TAB_CORNER_RADIUS + TRACK_PAD, track_bg, area);
    }
    let tabs_clip = Rect::new(
        track.x + TRACK_PAD,
        area.y,
        (track.w - 2.0 * TRACK_PAD).max(0.0),
        area.h,
    );

    let dragging = match app.pointer.drag {
        crate::app::Drag::Tab {
            index,
            grab_offset,
            active: true,
            ..
        } => Some((index, grab_offset)),
        _ => None,
    };

    let mut rename = app.tabs_state.search_state.rename.take();
    let mut x = tabs_clip.x - app.tabs_state.header_state.tab_scroll;

    for (i, &w) in widths.iter().enumerate() {
        let rect = Rect::new(x, y, w, TAB_PILL_HEIGHT);
        app.tabs_state.header_state.tab_rects.push(rect);
        let is_dragged = dragging.is_some_and(|(idx, _)| idx == i);

        if !is_dragged && rect.right() > tabs_clip.x && rect.x < tabs_clip.right() {
            let caret = draw_terminal_tab(app, frame, i, rect, tabs_clip, hits, rename.as_deref_mut());
            if caret.is_some() {
                app.ime.cursor = caret;
            }
        }
        x += w + TAB_GAP;
    }

    // 正在拖动的标签跟随鼠标水平移动，置顶绘制在其他标签之上。
    if let Some((idx, grab_offset)) = dragging
        && let Some(&orig) = app.tabs_state.header_state.tab_rects.get(idx)
    {
        let drag_x = (app.pointer.input_state.mouse.0 - grab_offset)
            .clamp(tabs_clip.x, (tabs_clip.right() - orig.w).max(tabs_clip.x));
        let drag_rect = Rect::new(drag_x, y, orig.w, TAB_PILL_HEIGHT);
        let covered = frame.covered(drag_rect, TAB_CORNER_RADIUS);
        frame.within(tabs_clip, |frame| {
            frame.shadow(drag_rect, TAB_CORNER_RADIUS, 6.0, 0.0, p.shadow, Some(covered));
        });
        let _ = draw_terminal_tab(app, frame, idx, drag_rect, tabs_clip, hits, rename.as_deref_mut());
    }
    app.tabs_state.search_state.rename = rename;

    // 两侧还有更多标签时画渐隐遮罩（融回胶囊轨道底色）。
    if app.tabs_state.header_state.tab_scroll > 0.5 {
        let left_fade = Rect::new(tabs_clip.x, y, TAB_FADE.min(tabs_clip.w / 2.0), TAB_PILL_HEIGHT);
        fade(frame, left_fade, fade_bg, true);
    }
    if app.tabs_state.header_state.tab_scroll < max_scroll - 0.5 {
        let fw = TAB_FADE.min(tabs_clip.w / 2.0);
        let right_fade = Rect::new(tabs_clip.right() - fw, y, fw, TAB_PILL_HEIGHT);
        fade(frame, right_fade, fade_bg, false);
    }

    let bar_gap = crate::theme::TAB_GAP;
    (track.right() + bar_gap).min(area.right() + bar_gap)
}

/// 在顶部标签胶囊内叠加克制的主题语义微染色（普通本地与本地保活无叠层）。
fn draw_tab_tint(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    tint: crate::app::hc::BackendTint,
    active: bool,
    clip: Rect,
) {
    let Some(overlay) = tint.overlay_color(p, active) else {
        return;
    };
    let (tint_rect, tint_radius) = if active {
        (rect.inset(0.5, 0.5), (TAB_CORNER_RADIUS - 0.5).max(0.0))
    } else {
        (rect, TAB_CORNER_RADIUS)
    };
    if tint_rect.w > 0.0 && tint_rect.h > 0.0 {
        frame.rect_clipped(tint_rect, tint_radius, overlay, clip);
    }
}

/// 单个终端标签：底色、状态点、名字、圆底关闭按钮或内联重命名输入框。
pub(super) fn draw_terminal_tab(
    app: &App,
    frame: &mut Frame<'_>,
    i: usize,
    rect: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, HeaderHit)>,
    rename: Option<&mut (u16, TextField)>,
) -> Option<Rect> {
    let p = &*app.theme_state.palette;
    let tab = &app.tabs_state.tabs[i];
    let tint = app.tab_backend_tint(tab);
    if let Some((_, field)) = rename.filter(|(id, _)| *id == tab.id) {
        draw_tab_fill(frame, p, rect, true, false, clip);
        draw_tab_tint(frame, p, rect, tint, true, clip);
        let focused = app.focus == Focus::Rename;
        let field_rect = rect.inset(3.0, 3.0);
        let area = field_rect.inset(6.0, 0.0);
        hits.push((rect.intersect(clip), HeaderHit::Tab(i)));
        let caret = frame.within(clip, |frame| {
            field_box(app, frame, field_rect, p.tab_fill, focused, false);
            draw_bar_field(app, frame, area, field, "", focused)
        });
        return caret
            .map(|c| c.intersect(clip))
            .filter(|c| c.w > 0.0 && c.h > 0.0);
    }

    let active = i == app.tabs_state.active;
    let hovered = matches!(
        app.tabs_state.header_state.hover_state.hover,
        Some(HeaderHit::Tab(j) | HeaderHit::Close(j) | HeaderHit::Unpin(j)) if j == i
    );
    draw_tab_fill(frame, p, rect, active, hovered, clip);
    draw_tab_tint(frame, p, rect, tint, active, clip);

    let color = match (active, tab.ended.is_some()) {
        (_, true) => p.text_dim,
        (true, _) => p.text,
        _ => p.text_muted,
    };
    let header_meta = app.tab_header_meta(tab.id);
    let agent_badges = header_meta.map_or(&[][..], |m| m.agent_badges.as_slice());
    let cutout_bg = if !active && app.per_pixel_transparent() {
        p.frame_bg.alpha(0.0)
    } else {
        let base = tab_surface_bg(p, active, hovered);
        tint.overlay_color(p, active)
            .map_or(base, |overlay| over(base, overlay))
    };

    // 无 Agent 图标的普通终端标签：对齐 Winc，将状态圆点垂直居中放在名字左侧（左缘 x + 10.0，直径 6.0）。
    let mut non_agent_leading_dot = false;
    if agent_badges.is_empty() {
        let dot_r = TAB_DOT / 2.0;
        let dot_center = (rect.x + 10.0 + dot_r, rect.y + TAB_PILL_HEIGHT / 2.0);
        if let Some(vs) = header_meta.and_then(|m| m.visual_state)
            && let Some(dot_color) = crate::app::agent_panel::agent_state_dot_color(p, vs)
        {
            draw_agent_status_indicator(
                frame,
                dot_center,
                dot_color,
                vs,
                AgentAnim::from_app(app),
                1.0,
                clip,
            );
            non_agent_leading_dot = true;
        } else if let Some(dot) = tab.group_mark().map(|mark| mark_color(p, mark)) {
            let at = Rect::new(dot_center.0 - dot_r, dot_center.1 - dot_r, TAB_DOT, TAB_DOT);
            frame.rect_clipped(at, dot_r, dot, clip);
            non_agent_leading_dot = true;
        }
    }

    draw_tab_label(
        app,
        frame,
        rect,
        clip,
        TabLabelSpec {
            label: tab_display_heading(app, tab),
            color,
            cutout_bg,
            badges: agent_badges,
            has_leading_dot: non_agent_leading_dot,
        },
    );

    // 底部 2px 进度条（方案 A：有 Agent 图标的标签由图标下方微条直接承载 OSC 7501 进度，避免双条叠加；
    // 仅对无 Agent 的普通终端保留 OSC 7501 底边进度条）。
    if agent_badges.is_empty()
        && let Some(pct) = header_meta.and_then(|m| m.progress)
    {
        let frac = f32::from(pct.min(100)) / 100.0;
        let bar_w = (rect.w - 16.0).max(0.0) * frac;
        if bar_w > 0.5 {
            let bar_color = header_meta
                .and_then(|m| m.progress_state)
                .and_then(|st| crate::app::agent_panel::agent_state_dot_color(p, st))
                .unwrap_or(p.accent);
            let bar = Rect::new(rect.x + 8.0, rect.bottom() - 3.0, bar_w, 2.0);
            frame.rect_clipped(bar, 1.0, bar_color, clip);
        }
    }

    let close = tab_close(rect);
    let close_hit = close.intersect(clip);
    if app.is_tab_pinned(i) {
        let on = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::Unpin(i));
        if on {
            frame.rect_clipped(close, close.h / 2.0, p.hover, clip);
        }
        let color = if on { p.text } else { p.text_muted };
        let pin_icon = if on {
            icons::Icon::PinOff
        } else {
            icons::Icon::Pin
        };
        icons::stroke(frame, pin_icon, center(close), color, clip);
        if close_hit.w > 0.0 && close_hit.h > 0.0 {
            hits.push((close_hit, HeaderHit::Unpin(i)));
        }
    } else {
        if active || hovered {
            let on = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::Close(i));
            draw_tab_close(frame, p, close, on, clip);
        }
        if close_hit.w > 0.0 && close_hit.h > 0.0 {
            hits.push((close_hit, HeaderHit::Close(i)));
        }
    }
    let tab_hit = rect.intersect(clip);
    if tab_hit.w > 0.0 && tab_hit.h > 0.0 {
        hits.push((tab_hit, HeaderHit::Tab(i)));
    }
    None
}

/// 在卡片（顶部标签或 Agent 面板行）左上角绘制统一的 `5×5` 静态状态小圆点。
pub(in crate::view) fn draw_status_dot(frame: &mut Frame<'_>, rect: Rect, color: Color, clip: Rect) {
    let at = Rect::new(rect.x + 5.0, rect.y + 5.0, 5.0, 5.0);
    frame.rect_clipped(at, 2.5, color, clip);
}

/// Agent 状态微动效的共享相位与开关参数。
#[derive(Clone, Copy)]
pub(in crate::view) struct AgentAnim {
    pub(in crate::view) phase_secs: f32,
    pub(in crate::view) animated: bool,
}

impl AgentAnim {
    pub(in crate::view) fn from_app(app: &App) -> Self {
        Self {
            phase_secs: app.agent_status_anim_phase(),
            animated: app.animations_enabled(),
        }
    }
}

/// 在指定中心点绘制统一的 Agent 状态小图标/动画指示器（四处 UI 共用，`scale` 控制缩放比例）：
/// - `Working`：旋转 250° 弧环 + 淡底轨（减弱动态效果时为静态点 + 淡环）；
/// - `Blocked`：实心核心点 + 1.4s 缓出扩散呼吸波纹环；
/// - `Error`：实心红点 + 静态外环（0 FPS）；
/// - `DoneUnread`：实心绿点（0 FPS）。
pub(in crate::view) fn draw_agent_status_indicator(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    state: crate::app::agent_panel::AgentVisualState,
    anim: AgentAnim,
    scale: f32,
    clip: Rect,
) {
    let AgentAnim {
        phase_secs,
        animated,
    } = anim;
    use crate::app::agent_panel::AgentVisualState;
    use std::f32::consts::{PI, TAU};

    let s = scale.max(0.5);
    let sw = 1.0 + (s - 1.0) * 0.55;
    let core_d = (5.0 * (1.0 + (s - 1.0) * 0.78)).round();
    let core_r = core_d / 2.0;

    match state {
        AgentVisualState::Working => {
            let r = 3.1 * s;
            let track = [Stroke::Arc(cx, cy, r, 0.0, TAU)];
            frame.stroke(&track, 1.2 * sw, color.alpha(0.22), clip);
            if animated {
                let start = (phase_secs / 0.9).fract() * TAU;
                let arc = [Stroke::Arc(cx, cy, r, start, start + 1.38 * PI)];
                frame.stroke(&arc, 1.35 * sw, color, clip);
            } else {
                let d = (4.6 * (1.0 + (s - 1.0) * 0.78)).round();
                let dot = Rect::new(cx - d / 2.0, cy - d / 2.0, d, d);
                frame.rect_clipped(dot, d / 2.0, color, clip);
            }
        }
        AgentVisualState::Blocked => {
            if animated {
                let t = (phase_secs / 1.4).fract();
                let ease = 1.0 - (1.0 - t) * (1.0 - t);
                let radius = (2.4 + 2.8 * ease) * s;
                let alpha = 0.58 * (1.0 - ease);
                if alpha > 0.02 {
                    let ring = [Stroke::Arc(cx, cy, radius, 0.0, TAU)];
                    frame.stroke(&ring, 1.1 * sw, color.alpha(alpha), clip);
                }
            } else {
                let ring = [Stroke::Arc(cx, cy, 3.9 * s, 0.0, TAU)];
                frame.stroke(&ring, 1.0 * sw, color.alpha(0.32), clip);
            }
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::Error => {
            let ring = [Stroke::Arc(cx, cy, 3.9 * s, 0.0, TAU)];
            frame.stroke(&ring, 1.0 * sw, color.alpha(0.28), clip);
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::DoneUnread => {
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::Idle | AgentVisualState::Ended => {}
    }
}

/// 标签与 Agent 面板共用的状态点颜色（对齐 Winc `mark_color`）。
pub(in crate::view) fn mark_color(p: &Palette, mark: TabMark) -> Color {
    match mark {
        TabMark::Blocked => p.warning,
        TabMark::Failed => p.error,
        TabMark::Finished => p.accent,
        TabMark::Busy => p.text_dim,
    }
}

/// 标签栏多 Agent 徽标并排时的中心间距（逻辑像素，12.5px 图标 + 5px 净间距，避免微流光条与右上角标碰撞）。
const TAB_AGENT_STEP: f32 = 17.5;

/// Agent 图标与状态指示的绘制规格。
#[derive(Clone, Copy)]
pub(in crate::view) struct AgentIconSpec {
    pub(in crate::view) kind: crate::agent::AgentKind,
    pub(in crate::view) center: (f32, f32),
    pub(in crate::view) icon_size: f32,
    pub(in crate::view) bar_h: f32,
    pub(in crate::view) state: crate::app::agent_panel::AgentVisualState,
    pub(in crate::view) progress: Option<u8>,
    pub(in crate::view) base_icon_color: Color,
    pub(in crate::view) cutout_bg: Color,
}

/// 方案 3（原色图标 + 底部微流光条 + 右上角完成绿点）：以 Agent 图标为核心、克制联动状态动效
/// （Agent 面板与顶栏标签共用，图标本身颜色保持不变，仅 Ended 降灰）：
/// - `Idle`：仅干净原色图标，零光条零圆点（0 FPS）；
/// - `Ended`：低不透明度单色图标（0 FPS）；
/// - `Working`：原色图标 + 底部蓝色微流光条（有 OSC 7501 进度时切为实测进度条；减弱动态效果时为静态居中条）；
/// - `Blocked`：原色图标 + 底部琥珀呼吸条（减弱动态效果时为静态琥珀条）；
/// - `DoneUnread`：原色图标 + 右上角静态镂空绿点，呼应 Tinc 图标上的绿色 `i` 点（0 FPS）；
/// - `Error`：原色图标 + 右上角静态镂空红点（0 FPS）。
pub(in crate::view) fn draw_agent_icon_with_status(
    frame: &mut Frame<'_>,
    p: &Palette,
    spec: AgentIconSpec,
    anim: AgentAnim,
    clip: Rect,
) {
    let AgentIconSpec {
        kind,
        center: (cx, cy),
        icon_size,
        bar_h,
        state,
        progress,
        base_icon_color,
        cutout_bg,
    } = spec;
    let AgentAnim {
        phase_secs,
        animated,
    } = anim;
    use crate::app::agent_panel::AgentVisualState;
    use std::f32::consts::TAU;

    let has_bar = matches!(state, AgentVisualState::Working | AgentVisualState::Blocked);
    let bar_gap = (bar_h * 1.0).clamp(2.0, 2.5);
    let icon_color = if state == AgentVisualState::Ended {
        p.text_dim
    } else {
        base_icon_color
    };

    // 1. 居中 Agent 图标（任何状态下位置固定，不随微流光条显隐跳动）
    let icon_rect = Rect::new(
        cx - icon_size / 2.0,
        cy - icon_size / 2.0,
        icon_size,
        icon_size,
    );
    super::agent_icons::draw(frame, kind, icon_rect, icon_color, clip);

    // 2. Working / Blocked 底部微流光条（或实测进度条），紧贴固定图标正下方
    if has_bar {
        let bar_w = icon_size.max(13.0);
        let bar_x = cx - bar_w / 2.0;
        let bar_y = icon_rect.bottom() + bar_gap;
        let bar_r = bar_h / 2.0;
        let track = Rect::new(bar_x, bar_y, bar_w, bar_h);
        let track_clip = track.intersect(clip);
        if track_clip.w > 0.0 && track_clip.h > 0.0 {
            match state {
                AgentVisualState::Working => {
                    frame.rect_clipped(track, bar_r, p.accent.alpha(0.22), clip);
                    if let Some(pct) = progress {
                        let fill_w = (bar_w * (f32::from(pct.min(100)) / 100.0)).max(bar_h);
                        let fill = Rect::new(bar_x, bar_y, fill_w, bar_h);
                        frame.rect_clipped(fill, bar_r, p.accent, track_clip);
                    } else if animated {
                        let seg_w = bar_w * 0.48;
                        let wave = 0.5 - 0.5 * ((phase_secs / 1.25).fract() * TAU).cos();
                        let seg_x = bar_x + (bar_w - seg_w) * wave;
                        let seg = Rect::new(seg_x, bar_y, seg_w, bar_h);
                        frame.rect_clipped(seg, bar_r, p.accent, track_clip);
                    } else {
                        let seg_w = bar_w * 0.56;
                        let seg = Rect::new(bar_x + (bar_w - seg_w) / 2.0, bar_y, seg_w, bar_h);
                        frame.rect_clipped(seg, bar_r, p.accent, track_clip);
                    }
                }
                AgentVisualState::Blocked => {
                    if animated {
                        let wave = 0.5 - 0.5 * ((phase_secs / 1.5).fract() * TAU).cos();
                        let alpha = 0.35 + 0.65 * wave;
                        let w = bar_w * (0.82 + 0.18 * wave);
                        let bar = Rect::new(cx - w / 2.0, bar_y, w, bar_h);
                        frame.rect_clipped(bar, bar_r, p.warning.alpha(alpha), clip);
                    } else {
                        frame.rect_clipped(track, bar_r, p.warning.alpha(0.85), clip);
                    }
                }
                _ => {}
            }
        }
    }

    // 3. DoneUnread / Error 右上角静态镂空角标（0 FPS）
    let corner_color = match state {
        AgentVisualState::DoneUnread => Some(p.git_added),
        AgentVisualState::Error => Some(p.error),
        _ => None,
    };
    if let Some(dot_color) = corner_color {
        let dot_r = (icon_size * 0.19).clamp(2.2, 3.1);
        let cutout_r = dot_r + (icon_size * 0.08).clamp(1.0, 1.35);
        let dx = cx + icon_size * 0.44 + 2.0;
        let dy = cy - icon_size * 0.44 - 2.0;
        let cutout = Rect::new(
            dx - cutout_r,
            dy - cutout_r,
            cutout_r * 2.0,
            cutout_r * 2.0,
        );
        frame.rect_clipped(cutout, cutout_r, cutout_bg, clip);
        let dot = Rect::new(dx - dot_r, dy - dot_r, dot_r * 2.0, dot_r * 2.0);
        frame.rect_clipped(dot, dot_r, dot_color, clip);
    }
}

/// 标签名称（可选左侧并排 Agent 徽标，每个图标各自携带方案 3 微流光条 / 右上角标状态）：
/// 路径中间省略，命令和进程名末尾截断（与 Winc 一致）。
/// 返回顶部标签页展示标题（优先保留用户手动重命名 `tab.name`，否则复用与 Agent 面板、
/// 多窗格浮窗及关闭确认框完全一致的 `resolve_agent_pane_heading` 规则，零堆分配）。
fn tab_display_heading<'a>(app: &'a App, tab: &'a TermTab) -> &'a str {
    if !tab.name.is_empty() {
        return &tab.name;
    }
    let agent = app
        .pane_agent_snapshot(tab.id)
        .and_then(|s| s.agent_name.as_deref());
    crate::app::agent_panel::resolve_agent_pane_heading(agent, &tab.title, tab.label())
}

/// 标签标题与徽标绘制参数。
#[derive(Clone, Copy)]
pub(super) struct TabLabelSpec<'a> {
    pub(super) label: &'a str,
    pub(super) color: Color,
    pub(super) cutout_bg: Color,
    pub(super) badges: &'a [crate::app::agent_panel::TabAgentBadge],
    pub(super) has_leading_dot: bool,
}

pub(super) fn draw_tab_label(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    spec: TabLabelSpec<'_>,
) {
    const ICON_SIZE: f32 = 12.5;
    const BAR_H: f32 = 2.0;
    const FIRST_CX: f32 = 13.5;

    let TabLabelSpec {
        label,
        color,
        cutout_bg,
        badges,
        has_leading_dot,
    } = spec;

    let text_left = if badges.is_empty() {
        if has_leading_dot {
            TAB_TEXT_LEFT + TAB_DOT_EXTRA_W
        } else {
            TAB_TEXT_LEFT
        }
    } else {
        // 标签被挤压变窄时优先保留最高优先级徽标，避免与右侧关闭按钮或标题碰撞。
        let usable = (rect.w - 24.0 - 20.0 - 26.0).max(0.0);
        let visible_count = ((usable / TAB_AGENT_STEP).floor() as usize + 1).clamp(1, badges.len());
        let icon_clip = rect.intersect(clip);
        if icon_clip.w > 0.0 && icon_clip.h > 0.0 {
            let p = &*app.theme_state.palette;
            let cy = rect.y + TAB_PILL_HEIGHT / 2.0;
            let anim = AgentAnim::from_app(app);
            for (idx, badge) in badges.iter().take(visible_count).enumerate() {
                let cx = rect.x + FIRST_CX + idx as f32 * TAB_AGENT_STEP;
                draw_agent_icon_with_status(
                    frame,
                    p,
                    AgentIconSpec {
                        kind: badge.kind,
                        center: (cx, cy),
                        icon_size: ICON_SIZE,
                        bar_h: BAR_H,
                        state: badge.visual_state,
                        progress: badge.progress,
                        base_icon_color: color,
                        cutout_bg,
                    },
                    anim,
                    icon_clip,
                );
            }
        }
        26.0 + (visible_count.saturating_sub(1)) as f32 * TAB_AGENT_STEP
    };
    let text = Rect::new(
        rect.x + text_left,
        rect.y,
        (rect.w - text_left - 24.0).max(0.0),
        TAB_PILL_HEIGHT,
    );
    let label = if label.contains(['/', '\\']) {
        ellipsize_cached(app, frame, label, app.theme_state.fonts.ui, text.w)
    } else {
        truncate_end_cached(app, frame, label, app.theme_state.fonts.ui, text.w)
    };
    ui_text(frame, app, text.x, text, &label, color, text.intersect(clip));
}

