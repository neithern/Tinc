//! 终端顶部标题栏、标签页与统一 Agent 状态图标绘制。

use super::*;
use cpui_render::Stroke;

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

    let partial = app.is_partial_frame();
    let mut hits = if partial {
        let mut hits = std::mem::take(&mut app.runtime_caches.render_cache.scratch.header_hits_discard);
        hits.clear();
        hits
    } else {
        let mut hits = std::mem::take(&mut app.tabs_state.header_state.header_hits);
        hits.clear();
        hits
    };
    let new_x = draw_header_tabs(app, frame, area, y, &mut hits);

    if let Some((pill, text)) = broadcast_pill {
        let hovered = app.tabs_state.header_state.hover_state.hover == Some(HeaderHit::BroadcastInput);
        let fill = if hovered { p.warning } else { p.warning.alpha(0.24) };
        let fg = if hovered { p.editor_bg } else { p.warning };
        frame.rect_clipped(pill, RADIUS_ROW, fill, header);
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
            loading: matches!(
                app.runtime_caches.probes.pending_connect_menu,
                Some(crate::app::ui_state::PendingConnectPopup::Header(_))
            ),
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

    if partial {
        hits.clear();
        app.runtime_caches.render_cache.scratch.header_hits_discard = hits;
    } else {
        app.tabs_state.header_state.header_hits = hits;
    }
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
    if app.is_partial_frame() && !frame.damaged(rect) {
        return;
    }
    let p = &app.theme_state.palette;
    let hovered = app.tabs_state.header_state.hover_state.hover == Some(hit);
    draw_button(frame, p, rect, clip, hovered, active);
    let spinner_slot = match hit {
        HeaderHit::NewAgentTab => Some(crate::app::activity::ActivitySlot::HeaderNewAgent),
        HeaderHit::ConnectMenu => Some(crate::app::activity::ActivitySlot::HeaderConnect),
        _ => None,
    };
    if loading {
        let center = center(rect);
        icons::spinner(frame, center, 5.5, super::spinner_turn(app), p.accent, clip);
        if let Some(slot) = spinner_slot {
            let ink = crate::app::damage_ink::spinner_ink_rect(center, 5.5, clip);
            app.runtime_caches.render_cache.activity.record(
                slot,
                crate::app::activity::ActivityKind::Spinner,
                ink,
            );
        }
    } else {
        if let Some(slot) = spinner_slot {
            app.runtime_caches.render_cache.activity.clear(slot);
        }
        let color = if hovered || active { p.text } else { p.text_muted };
        draw_icon(frame, center(rect), color, clip);
    }
    hits.push((rect, hit));
}

/// 绘制横向标签列表：按名称自适应宽度（`fit_named_tabs_into`）、超出时横向滚动与两端渐隐。
/// 返回「+」新建按钮的左沿 x 坐标。
pub(super) fn draw_header_tabs(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    hits: &mut Vec<(Rect, HeaderHit)>,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let n = app.tabs_state.tabs.len();
    let partial = app.is_partial_frame();
    if !partial {
        app.tabs_state.header_state.tab_rects.clear();
    }
    if n == 0 {
        app.tabs_state.header_state.tab_scroll = 0.0;
        app.tabs_state.header_state.tab_max_scroll = 0.0;
        return area.x;
    }

    app.sync_agent_snapshots();
    let inner_room = area.w.max(0.0);
    let ui_size = app.theme_state.fonts.ui;
    // 每个标签按名字宽度 + 左右留白/关闭按钮（46px）算期望宽度；
    // 单图标（Tinc Logo 或单个 Agent 图标）统一预留 14px，多 Agent 徽标按并排间距额外预留。
    let mut names = std::mem::take(&mut app.runtime_caches.render_cache.scratch.tab_names);
    names.clear();
    names.extend(app.tabs_state.tabs.iter().map(|tab| {
        let header_meta = app.tab_header_meta(tab.id);
        let badge_count = header_meta.map_or(0, |m| m.agent_badges.len());
        let icon_extra = 14.0 + (badge_count.saturating_sub(1)) as f32 * TAB_AGENT_STEP;
        let label = match app.tabs_state.search_state.rename.as_deref() {
            Some((id, field)) if *id == tab.id => field.text(),
            _ => tab_display_heading(app, tab),
        };
        (measure_cached(app, frame, ui_size, label) + 46.0 + icon_extra).ceil()
    }));
    let mut widths = std::mem::take(&mut app.runtime_caches.render_cache.scratch.tab_widths);
    fit_named_tabs_into(&mut widths, &names, inner_room);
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

    // 紧凑标签轨道（零内边距）：标签与轨道四边齐平；逐像素透明模式下改用半透明轨道，让未激活标签随外框一起透出毛玻璃。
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
    let track = Rect::new(area.x, y, total.min(area.w), TAB_PILL_HEIGHT);
    if track.w > 0.0 {
        frame.rect_clipped(track, TAB_CORNER_RADIUS, track_bg, area);
    }
    let tabs_clip = Rect::new(track.x, area.y, track.w, area.h);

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
        if !partial {
            app.tabs_state.header_state.tab_rects.push(rect);
        }
        let is_dragged = dragging.is_some_and(|(idx, _)| idx == i);

        if !is_dragged
            && rect.right() > tabs_clip.x
            && rect.x < tabs_clip.right()
            && (!partial || frame.damaged(rect))
        {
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
    widths.clear();
    app.runtime_caches.render_cache.scratch.tab_widths = widths;
    (track.right() + bar_gap).min(area.right() + bar_gap)
}

/// 绘制标签的快捷键数字角标，复用关闭按钮槽位并与标签圆角对齐。
fn draw_tab_number(
    app: &App,
    frame: &mut Frame<'_>,
    close: Rect,
    digit: char,
    active: bool,
    clip: Rect,
) {
    const SIZE: f32 = 14.0;
    let p = &*app.theme_state.palette;
    let badge = Rect::new(
        close.x + (close.w - SIZE) / 2.0,
        close.y + (close.h - SIZE) / 2.0,
        SIZE,
        SIZE,
    );
    let fill = p.text.alpha(if p.dark { 0.14 } else { 0.09 });
    frame.rect_clipped(badge, 3.5, fill, clip);
    let size = app.theme_state.fonts.ui_small;
    let mut buf = [0u8; 4];
    let text = digit.encode_utf8(&mut buf);
    let cap = app.theme_state.metrics.ui.cap_height * (size / app.theme_state.fonts.ui);
    let baseline = (badge.y + (badge.h + cap) / 2.0).round();
    let w = frame.measure(Font::ui(size), text);
    let x = ((badge.x + (badge.w - w) / 2.0) * 2.0).round() / 2.0;
    let color = if active { p.text } else { p.text_muted };
    frame.text(Font::ui(size), (x, baseline), text, color, clip);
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
    if let Some((_, field)) = rename.filter(|(id, _)| *id == tab.id) {
        draw_tab_fill(frame, p, rect, true, false, clip);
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
    let env_tint = app
        .tab_session_env_name(tab)
        .map(|env_name| crate::view::session_env_tab_tint(p, env_name, active));
    if let Some(tint) = env_tint {
        let (tint_rect, tint_r) = if active {
            (rect.inset(0.5, 0.5), (TAB_CORNER_RADIUS - 0.5).max(0.0))
        } else {
            (rect, TAB_CORNER_RADIUS)
        };
        if tint_rect.w > 0.0 && tint_rect.h > 0.0 {
            frame.rect_clipped(tint_rect, tint_r, tint, clip);
        }
    }

    let color = match (active, tab.ended.is_some()) {
        (_, true) => p.text_dim,
        (true, _) => p.text,
        _ => p.text_muted,
    };
    let header_meta = app.tab_header_meta(tab.id);
    let agent_badges = header_meta.map_or(&[][..], |m| m.agent_badges.as_slice());
    let base_surface = if !active && app.per_pixel_transparent() {
        p.frame_bg.alpha(0.0)
    } else {
        tab_surface_bg(p, active, hovered)
    };
    let cutout_bg = match env_tint {
        Some(tint) if active || !app.per_pixel_transparent() => crate::view::over(base_surface, tint),
        _ => base_surface,
    };

    // 无 Agent 图标的普通终端标签：常驻显示静态 Tinc `>_` 矢量 Logo；
    // 有状态（含忙碌/等待/完成/出错）时统一在右上角绘制与 Agent 标签一致的镂空彩色圆点。
    let non_agent_dot_spec = if agent_badges.is_empty() {
        resolve_status_dot(
            p,
            header_meta
                .and_then(|m| m.visual_state)
                .unwrap_or(crate::app::agent_panel::AgentVisualState::Idle),
            crate::app::ipc_ops::group_effective_mark(tab),
        )
    } else {
        None
    };

    draw_tab_label(
        app,
        frame,
        rect,
        clip,
        TabLabelSpec {
            tab_id: tab.id,
            label: tab_display_heading(app, tab),
            color,
            cutout_bg,
            badges: agent_badges,
            non_agent_dot_spec,
        },
    );

    // 底部 2px 进度条：仅反映当前标签页内处于激活态窗格的 OSC 7501 进度（避免被后台分屏干扰）。
    if tab.ended.is_none()
        && let Some(snap) = app.pane_agent_snapshot(tab.id)
        && let Some(pct) = snap.progress
    {
        let frac = f32::from(pct.min(100)) / 100.0;
        let bar_w = (rect.w - 16.0).max(0.0) * frac;
        if bar_w > 0.5 {
            let bar = Rect::new(rect.x + 8.0, rect.bottom() - 4.0, bar_w, 2.0);
            frame.rect_clipped(bar, 1.0, p.accent, clip);
        }
    }

    let close = tab_close(rect);
    let close_hit = close.intersect(clip);
    if let Some(digit) = app.tab_number_hint(i) {
        draw_tab_number(app, frame, close, digit, active, clip);
        if close_hit.w > 0.0 && close_hit.h > 0.0 {
            let hit = if app.is_tab_pinned(i) {
                HeaderHit::Unpin(i)
            } else {
                HeaderHit::Close(i)
            };
            hits.push((close_hit, hit));
        }
    } else if app.is_tab_pinned(i) {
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

/// Agent 状态微动效的共享相位与开关参数。
#[derive(Clone, Copy)]
pub(in crate::view) struct AgentAnim {
    pub(in crate::view) phase_secs: f32,
    pub(in crate::view) animated: bool,
}

impl AgentAnim {
    /// 静态状态参数（用于多窗格浮窗等始终不播放呼吸动画的控件）。
    pub(in crate::view) const STATIC: Self = Self {
        phase_secs: 0.0,
        animated: false,
    };

    pub(in crate::view) fn from_app(app: &App) -> Self {
        let animated = crate::app::agent_panel::AGENT_STATUS_DOT_BREATHING
            && app.animations_enabled()
            && app.window_host.flags.focused;
        Self {
            phase_secs: if animated {
                app.agent_status_anim_phase()
            } else {
                0.0
            },
            animated,
        }
    }
}

/// 标签与 Agent 面板共用的状态点颜色（对齐 Winc `mark_color`）。
fn mark_color(p: &Palette, mark: TabMark) -> Color {
    match mark {
        TabMark::Blocked => p.warning,
        TabMark::Failed => p.error,
        TabMark::Finished => p.git_added,
        TabMark::Busy => p.accent,
    }
}

/// 统一解析状态圆点颜色与用于呼吸动画的视觉状态：
/// - 若 `visual_state` 本身有语义色（`Working`/`Blocked`/`DoneUnread`/`Error`），直接使用；
/// - 仅当 `visual_state == Idle` 时回退到命令块/进程标记 `mark`，且 `TabMark::Busy` 映射到 `Working` 驱动呼吸。
pub(in crate::view) fn resolve_status_dot(
    p: &Palette,
    visual_state: crate::app::agent_panel::AgentVisualState,
    mark: Option<TabMark>,
) -> Option<(Color, crate::app::agent_panel::AgentVisualState)> {
    use crate::app::agent_panel::{AgentVisualState, agent_state_dot_color};
    agent_state_dot_color(p, visual_state)
        .map(|color| (color, visual_state))
        .or_else(|| {
            (visual_state == AgentVisualState::Idle)
                .then_some(mark)
                .flatten()
                .map(|m| {
                    let anim_state = if m == TabMark::Busy {
                        AgentVisualState::Working
                    } else {
                        visual_state
                    };
                    (mark_color(p, m), anim_state)
                })
        })
}

/// 标签栏多 Agent 徽标并排时的中心间距（逻辑像素，12.5px 图标 + 5px 净间距，避免右上角标碰撞）。
const TAB_AGENT_STEP: f32 = 17.5;

/// Agent 图标与状态指示的绘制规格。
#[derive(Clone, Copy)]
pub(in crate::view) struct AgentIconSpec<'a> {
    pub(in crate::view) icon: crate::app::agent_panel::AgentBadgeIconRef<'a>,
    pub(in crate::view) center: (f32, f32),
    pub(in crate::view) icon_size: f32,
    pub(in crate::view) state: crate::app::agent_panel::AgentVisualState,
    pub(in crate::view) base_icon_color: Color,
    pub(in crate::view) cutout_bg: Color,
    /// 是否在图标右上角绘制状态镂空圆点（仅空间有限的顶栏标签开启）。
    pub(in crate::view) show_corner_dot: bool,
}

/// 计算 `Working` / `Blocked` 状态圆点的呼吸透明度（静态状态或关闭动效时为 `1.0`）。
pub(in crate::view) fn agent_dot_alpha(
    state: crate::app::agent_panel::AgentVisualState,
    anim: AgentAnim,
) -> f32 {
    use crate::app::agent_panel::AgentVisualState;
    if anim.animated && matches!(state, AgentVisualState::Working | AgentVisualState::Blocked) {
        let period = if state == AgentVisualState::Working { 1.25 } else { 1.5 };
        let wave = 0.5 - 0.5 * ((anim.phase_secs / period).fract() * std::f32::consts::TAU).cos();
        0.35 + 0.65 * wave
    } else {
        1.0
    }
}

/// 计算右上角镂空状态圆点的局部脏区（含抗锯齿/描边外扩 3px），与 [`draw_corner_status_dot`] 同源。
fn corner_status_dot_damage(center: (f32, f32), icon_size: f32, clip: Rect) -> Rect {
    let (cx, cy) = center;
    let dot_r = (icon_size * 0.19).clamp(2.2, 3.1);
    let cutout_r = dot_r + (icon_size * 0.08).clamp(1.0, 1.35);
    let pad = 3.0;
    let r = cutout_r + pad;
    let dx = cx + icon_size * 0.44 + 2.0;
    let dy = cy - icon_size * 0.44 - 2.0;
    Rect::new(dx - r, dy - r, r * 2.0, r * 2.0).intersect(clip)
}

/// 在图标右上角绘制带底色镂空描边的统一状态圆点（供 Agent 图标与非 Agent Tinc Logo 共用）。
fn draw_corner_status_dot(
    frame: &mut Frame<'_>,
    center: (f32, f32),
    icon_size: f32,
    base_dot: Color,
    dot_alpha: f32,
    cutout_bg: Color,
    clip: Rect,
) {
    let (cx, cy) = center;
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
    frame.rect_clipped(dot, dot_r, base_dot.alpha(dot_alpha), clip);
}

/// 绘制非 Agent 终端标签的静态 Tinc 矢量 Logo（`>` + `_`，呼应 `assets/icon.svg`）：
/// - 空闲 / 结束：静态前景色 `>_`，无右上角圆点（0 FPS）；
/// - 有状态（`Working` / `Busy` / `Blocked` / `DoneUnread` / `Error` 等）：静态 `>_` + 右上角统一镂空彩色圆点。
#[allow(clippy::too_many_arguments)]
fn draw_tinc_terminal_icon_with_status(
    frame: &mut Frame<'_>,
    center: (f32, f32),
    icon_size: f32,
    icon_color: Color,
    cutout_bg: Color,
    dot_spec: Option<(Color, crate::app::agent_panel::AgentVisualState)>,
    anim: AgentAnim,
    clip: Rect,
) {
    let (cx, cy) = center;
    let x_left = cx - icon_size * 0.38;
    let x_apex = cx - icon_size * 0.08;
    let y_top = cy - icon_size * 0.30;
    let y_bot = cy + icon_size * 0.30;
    let chevron_w = (icon_size * 0.135).clamp(1.3, 2.0);
    frame.stroke(
        &[
            Stroke::Line(x_left, y_top, x_apex, cy),
            Stroke::Line(x_apex, cy, x_left, y_bot),
        ],
        chevron_w,
        icon_color,
        clip,
    );

    let bar_x0 = cx + icon_size * 0.08;
    let bar_x1 = cx + icon_size * 0.42;
    let bar_y = y_bot;
    let bar_w = (icon_size * 0.125).clamp(1.25, 1.85);
    frame.stroke(
        &[Stroke::Line(bar_x0, bar_y, bar_x1, bar_y)],
        bar_w,
        icon_color,
        clip,
    );

    if let Some((base_dot, anim_state)) = dot_spec {
        draw_corner_status_dot(
            frame,
            center,
            icon_size,
            base_dot,
            agent_dot_alpha(anim_state, anim),
            cutout_bg,
            clip,
        );
    }
}

/// 统一 Agent 图标绘制（图标下方不再绘制微进度条；仅 `show_corner_dot == true` 时在右上角绘镂空状态点）：
/// - `Idle`：仅干净原色图标，零圆点（0 FPS）；
/// - `Ended`：低不透明度单色图标（0 FPS）；
/// - `Working` / `Blocked`：若开启角标，右上角镂空圆点轻呼吸（蓝 / 琥珀）；
/// - `DoneUnread` / `Error`：若开启角标，右上角静态镂空圆点（绿 / 红，0 FPS）。
pub(in crate::view) fn draw_agent_icon_with_status(
    app: &App,
    frame: &mut Frame<'_>,
    p: &Palette,
    spec: AgentIconSpec<'_>,
    anim: AgentAnim,
    clip: Rect,
) {
    let AgentIconSpec {
        icon,
        center: (cx, cy),
        icon_size,
        state,
        base_icon_color,
        cutout_bg,
        show_corner_dot,
    } = spec;
    use crate::app::agent_panel::{AgentBadgeIconRef, AgentVisualState};

    let icon_color = if state == AgentVisualState::Ended {
        p.text_dim
    } else {
        base_icon_color
    };

    // 1. 居中 Agent 图标
    let icon_rect = Rect::new(
        cx - icon_size / 2.0,
        cy - icon_size / 2.0,
        icon_size,
        icon_size,
    );
    match icon {
        AgentBadgeIconRef::Builtin(kind) => {
            super::agent_icons::draw(frame, kind, icon_rect, icon_color, clip);
        }
        AgentBadgeIconRef::Custom(name) => {
            let alpha = if state == AgentVisualState::Ended {
                0.45
            } else {
                1.0
            };
            super::agent_icons::draw_custom_badge(frame, app, name, icon_rect, alpha, clip);
        }
    }

    // 2. 右上角统一状态镂空圆点（仅顶栏标签开启；其余位置由右侧 7px 状态圆点承担）
    if show_corner_dot && let Some(base_dot) = crate::app::agent_panel::agent_state_dot_color(p, state) {
        draw_corner_status_dot(
            frame,
            (cx, cy),
            icon_size,
            base_dot,
            agent_dot_alpha(state, anim),
            cutout_bg,
            clip,
        );
    }
}

/// 返回顶部标签页展示标题（优先保留用户手动重命名 `tab.name`，否则复用与 Agent 面板、
/// 多窗格浮窗及关闭确认框完全一致的 `resolve_agent_pane_heading` 规则，零堆分配）。
pub(in crate::view) fn tab_display_heading<'a>(app: &'a App, tab: &'a TermTab) -> &'a str {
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
    pub(super) tab_id: u16,
    pub(super) label: &'a str,
    pub(super) color: Color,
    pub(super) cutout_bg: Color,
    pub(super) badges: &'a [crate::app::agent_panel::TabAgentBadge],
    pub(super) non_agent_dot_spec: Option<(Color, crate::app::agent_panel::AgentVisualState)>,
}

pub(super) fn draw_tab_label(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    spec: TabLabelSpec<'_>,
) {
    const ICON_SIZE: f32 = 12.5;
    const FIRST_CX: f32 = 13.5;

    let TabLabelSpec {
        tab_id,
        label,
        color,
        cutout_bg,
        badges,
        non_agent_dot_spec,
    } = spec;
    app.runtime_caches.render_cache.animated_header_dots.clear_key(tab_id);

    let icon_clip = rect.intersect(clip);
    let text_left = if badges.is_empty() {
        if icon_clip.w > 0.0 && icon_clip.h > 0.0 {
            let cy = rect.y + TAB_PILL_HEIGHT / 2.0;
            let anim = AgentAnim::from_app(app);
            let center = (rect.x + FIRST_CX, cy);
            draw_tinc_terminal_icon_with_status(
                frame,
                center,
                ICON_SIZE,
                color,
                cutout_bg,
                non_agent_dot_spec,
                anim,
                icon_clip,
            );
            if anim.animated
                && let Some((_, anim_state)) = non_agent_dot_spec
                && anim_state.is_animated()
            {
                app.runtime_caches.render_cache.animated_header_dots.record_union(
                    tab_id,
                    corner_status_dot_damage(center, ICON_SIZE, icon_clip),
                );
            }
        }
        26.0
    } else {
        // 标签被挤压变窄时优先保留最高优先级徽标，避免与右侧关闭按钮或标题碰撞。
        let usable = (rect.w - 24.0 - 20.0 - 26.0).max(0.0);
        let visible_count = ((usable / TAB_AGENT_STEP).floor() as usize + 1).clamp(1, badges.len());
        if icon_clip.w > 0.0 && icon_clip.h > 0.0 {
            let p = &*app.theme_state.palette;
            let cy = rect.y + TAB_PILL_HEIGHT / 2.0;
            let anim = AgentAnim::from_app(app);
            for (idx, badge) in badges.iter().take(visible_count).enumerate() {
                let cx = rect.x + FIRST_CX + idx as f32 * TAB_AGENT_STEP;
                draw_agent_icon_with_status(
                    app,
                    frame,
                    p,
                    AgentIconSpec {
                        icon: badge.icon.as_ref(),
                        center: (cx, cy),
                        icon_size: ICON_SIZE,
                        state: badge.visual_state,
                        base_icon_color: color,
                        cutout_bg,
                        show_corner_dot: true,
                    },
                    anim,
                    icon_clip,
                );
                if anim.animated && badge.visual_state.is_animated() {
                    app.runtime_caches.render_cache.animated_header_dots.record_union(
                        tab_id,
                        corner_status_dot_damage((cx, cy), ICON_SIZE, icon_clip),
                    );
                }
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

#[cfg(test)]
mod tests {
    use super::{TabMark, resolve_status_dot};
    use crate::app::agent_panel::AgentVisualState;

    #[test]
    fn non_agent_status_dot_spec_maps_idle_busy_and_notifications() {
        let themes = crate::theme::Themes::built_in();
        let p = &*themes.list(true)[0].palette;
        assert_eq!(resolve_status_dot(p, AgentVisualState::Idle, None), None);
        assert_eq!(
            resolve_status_dot(p, AgentVisualState::Idle, Some(TabMark::Busy)),
            Some((p.accent, AgentVisualState::Working))
        );
        assert_eq!(
            resolve_status_dot(p, AgentVisualState::Working, None),
            Some((p.accent, AgentVisualState::Working))
        );
        assert_eq!(
            resolve_status_dot(p, AgentVisualState::Blocked, None),
            Some((p.warning, AgentVisualState::Blocked))
        );
        assert_eq!(
            resolve_status_dot(p, AgentVisualState::Idle, Some(TabMark::Finished)),
            Some((p.git_added, AgentVisualState::Idle))
        );
        assert_eq!(
            resolve_status_dot(p, AgentVisualState::Idle, Some(TabMark::Failed)),
            Some((p.error, AgentVisualState::Idle))
        );
    }
}

