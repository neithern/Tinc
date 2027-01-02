//! `render_loop` 单元测试与 `Wake` 累加器回归测试。

use super::damage::{
    SPINNER_FRAME_INTERVAL, merge_scroll_blit_with_pending_damage, pty_frame_interval_for,
    push_animated_dot_damage, scroll_redraw_deadline, scroll_redraw_deadline_for,
    should_defer_pty_vsync, should_redraw_on_unoccluded, should_schedule_agent_anim_wake,
};
use super::wake::Wake;
use crate::app::{
    IpcWaiter, ScrollRedrawKind, SharedConfig, Size, TincApp, agent_panel, frame_damage, layout,
    scroll_blit, settings, terminal, ui_state, update,
};
use cpui_render::Rect;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn hz(mhz: u64) -> Duration {
    Duration::from_nanos(1_000_000_000_000 / mhz)
}

#[test]
fn pty_frame_interval_uses_vsync_stride_near_60hz() {
    assert_eq!(pty_frame_interval_for(hz(30_000)), hz(30_000));
    assert_eq!(pty_frame_interval_for(hz(60_000)), hz(60_000));
    assert_eq!(pty_frame_interval_for(hz(90_000)), hz(90_000));
    assert_eq!(pty_frame_interval_for(hz(120_000)), hz(60_000));
    // 144Hz 屏每 2 个 VSync = 72Hz，而不是时间阈值造成的 48Hz。
    assert_eq!(pty_frame_interval_for(hz(144_000)), hz(144_000) * 2);
    // 165Hz 取 2× ≈ 82.5Hz，240Hz 取 4× = 60Hz。
    assert_eq!(pty_frame_interval_for(hz(165_000)), hz(165_000) * 2);
    assert_eq!(pty_frame_interval_for(hz(240_000)), hz(240_000) * 4);
}

#[test]
fn pty_vsync_defer_skips_8ms_tick_and_draws_on_16ms_tick() {
    let pty_interval = pty_frame_interval_for(Duration::from_micros(8_333));
    assert!(should_defer_pty_vsync(Duration::from_micros(8_333), pty_interval));
    assert!(!should_defer_pty_vsync(Duration::from_millis(16), pty_interval));
    assert!(!should_defer_pty_vsync(Duration::from_micros(16_667), pty_interval));
}

#[test]
fn pty_vsync_defer_on_144hz_draws_every_second_tick() {
    let pty_interval = pty_frame_interval_for(hz(144_000));
    assert!(should_defer_pty_vsync(hz(144_000), pty_interval));
    assert!(!should_defer_pty_vsync(hz(144_000) * 2, pty_interval));
}

#[test]
fn occluded_window_skips_agent_anim_wake_and_restores_on_unocclude() {
    assert!(should_schedule_agent_anim_wake(true, true, false, false, true));
    assert!(!should_schedule_agent_anim_wake(true, false, false, false, true));
    assert!(!should_schedule_agent_anim_wake(true, true, false, true, true));
    assert!(!should_schedule_agent_anim_wake(true, true, true, false, true));
    assert!(!should_schedule_agent_anim_wake(false, true, false, false, true));
    assert!(!should_schedule_agent_anim_wake(true, true, false, false, false));

    assert!(should_redraw_on_unoccluded(true, false, true, false));
    assert!(should_redraw_on_unoccluded(true, false, false, true));
    assert!(!should_redraw_on_unoccluded(true, false, false, false));
    assert!(!should_redraw_on_unoccluded(true, true, true, true));
    assert!(!should_redraw_on_unoccluded(false, false, true, true));
}

#[test]
fn dot_and_blink_damage_stays_partial_within_max_slots() {
    let mut combined = frame_damage::FrameDamage::None;
    let header_dot = cpui_render::Rect::new(120.0, 10.0, 14.0, 14.0);
    let sidebar_dot = cpui_render::Rect::new(180.0, 96.0, 13.0, 13.0);
    let cursor_blink = cpui_render::Rect::new(320.0, 240.0, 10.0, 20.0);
    combined.add_rect(cursor_blink);
    combined.add_rect(header_dot);
    combined.add_rect(sidebar_dot);
    match combined.resolve(cpui_render::Rect::new(0.0, 0.0, 1280.0, 800.0)) {
        frame_damage::ResolvedDamage::Partial(rects) => {
            assert_eq!(rects.len(), 3);
        }
        frame_damage::ResolvedDamage::Full => {
            panic!("expected partial damage for header dot + sidebar dot + cursor blink");
        }
    }
}

#[test]
fn merge_scroll_blit_with_pending_damage_allows_disjoint_and_rejects_overlap_or_overflow() {
    use cpui_render::Rect;
    use frame_damage::DamageRects;

    let window = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let scroll_area = Some(Rect::new(0.0, 44.0, 1280.0, 756.0));
    let mut blit = DamageRects::default();
    blit.push_if_room(Rect::new(0.0, 780.0, 1280.0, 20.0));

    // 1. 顶栏圆点不与 scroll_area 相交，合并后共 2 槽，允许局部搬移。
    let mut header_dot = DamageRects::default();
    header_dot.push_if_room(Rect::new(120.0, 10.0, 14.0, 14.0));
    let merged = merge_scroll_blit_with_pending_damage(scroll_area, &blit, &header_dot, window)
        .expect("disjoint header dot should merge with scroll blit");
    assert_eq!(merged.len(), 2);

    // 2. 与 scroll_area 重叠的脏区必须退回整帧，防止残影。
    let mut overlap = DamageRects::default();
    overlap.push_if_room(Rect::new(10.0, 100.0, 20.0, 20.0));
    assert!(merge_scroll_blit_with_pending_damage(scroll_area, &blit, &overlap, window).is_none());

    // 3. 合并后超过 16 槽必须退回整帧。
    let mut too_many = DamageRects::default();
    for i in 0..frame_damage::MAX_PARTIAL_RECTS {
        assert!(too_many.push_if_room(Rect::new(i as f32 * 40.0, 4.0, 10.0, 10.0)));
    }
    assert!(merge_scroll_blit_with_pending_damage(scroll_area, &blit, &too_many, window).is_none());
}

#[test]
fn scroll_redraw_coalescing_defers_only_inside_frame_interval() {
    let interval = Duration::from_micros(16_667);
    let last = Instant::now();
    let now = last + Duration::from_millis(8);
    assert_eq!(scroll_redraw_deadline(Some(last), now, interval), Some(last + interval));
    assert_eq!(scroll_redraw_deadline(Some(last), last + interval, interval), None);
    assert_eq!(scroll_redraw_deadline(Some(last), last + interval + Duration::from_millis(2), interval), None);
    assert_eq!(scroll_redraw_deadline(None, now, interval), None);
    // Wayland 交由合成器帧回调自然节流，不叠加软件定时器推迟。
    assert_eq!(scroll_redraw_deadline_for(true, Some(last), now, interval), None);
    assert_eq!(
        scroll_redraw_deadline_for(false, Some(last), now, interval),
        Some(last + interval)
    );
}

#[test]
fn scroll_redraw_kind_merges_same_scope_and_upgrades_mixed() {
    assert_eq!(ScrollRedrawKind::Terminal.merge(ScrollRedrawKind::Terminal), ScrollRedrawKind::Terminal);
    assert_eq!(ScrollRedrawKind::Settings.merge(ScrollRedrawKind::Settings), ScrollRedrawKind::Settings);
    assert_eq!(ScrollRedrawKind::Other.merge(ScrollRedrawKind::Other), ScrollRedrawKind::Other);
    assert_eq!(ScrollRedrawKind::Terminal.merge(ScrollRedrawKind::Settings), ScrollRedrawKind::Other);
    assert_eq!(ScrollRedrawKind::Settings.merge(ScrollRedrawKind::Other), ScrollRedrawKind::Other);
    assert_eq!(ScrollRedrawKind::Terminal.merge(ScrollRedrawKind::Other), ScrollRedrawKind::Other);
}

#[test]
fn animated_dot_damage_keeps_separate_rects_and_degrades_gracefully() {
    use cpui_render::Rect;
    use frame_damage::{FrameDamage, ResolvedDamage};
    use ui_state::AnimatedDotSlots;

    let window = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let header = AnimatedDotSlots::default();
    let sidebar = AnimatedDotSlots::default();

    // 无记录返回 false 以走整条顶栏/侧栏兜底。
    let mut d = FrameDamage::None;
    assert!(!push_animated_dot_damage(&header, &sidebar, &mut d));

    // 两个相距很远的顶栏圆点 + 1 个侧栏圆点：保持 3 个独立小矩形，不膨胀为整条顶栏。
    header.record_union(1, Rect::new(40.0, 10.0, 14.0, 14.0));
    header.record_union(2, Rect::new(900.0, 10.0, 14.0, 14.0));
    sidebar.record_union(10, Rect::new(180.0, 120.0, 14.0, 14.0));
    let mut d = FrameDamage::None;
    assert!(push_animated_dot_damage(&header, &sidebar, &mut d));
    match d.resolve(window) {
        ResolvedDamage::Partial(rects) => assert_eq!(rects.len(), 3),
        ResolvedDamage::Full => panic!("expected 3 separate dot rects"),
    }

    // 1 个闪烁光标矩形 + 3 个圆点在 16 槽预算内仍保持 4 个独立小矩形。
    let mut d = FrameDamage::None;
    d.add_rect(Rect::new(400.0, 400.0, 10.0, 18.0));
    assert!(push_animated_dot_damage(&header, &sidebar, &mut d));
    match d.resolve(window) {
        ResolvedDamage::Partial(rects) => assert_eq!(rects.len(), 4),
        ResolvedDamage::Full => panic!("expected 4 separate rects within budget"),
    }

    // 槽位只剩 2 个时，4 个圆点退化为顶栏/侧栏各 1 个外包盒且仍不超过 16 槽。
    sidebar.record_union(11, Rect::new(180.0, 220.0, 14.0, 14.0));
    let mut d = FrameDamage::None;
    for i in 0..14 {
        d.add_rect(Rect::new(i as f32 * 60.0, 600.0, 10.0, 10.0));
    }
    assert!(push_animated_dot_damage(&header, &sidebar, &mut d));
    match d.resolve(window) {
        ResolvedDamage::Partial(rects) => assert_eq!(rects.len(), 16),
        ResolvedDamage::Full => panic!("expected 14 rects + 2 region unions"),
    }
}

#[test]
fn scroll_blit_reset_clears_pending_scroll() {
    let mut sb = scroll_blit::ScrollBlitState {
        valid: true,
        pending_scroll: true,
        content_invalidated: true,
        ..Default::default()
    };
    sb.reset_baseline();
    assert!(!sb.valid);
    assert!(!sb.pending_scroll);
    assert!(!sb.content_invalidated);
}

#[test]
fn wake_accumulator_tracks_earliest_deadline_and_driver_branches() {
    let now = Instant::now();
    let t1 = now + Duration::from_millis(50);
    let t2 = now + Duration::from_millis(20);
    let t3 = now + Duration::from_millis(80);
    let mut w = Wake::new(now);
    w.at(t1);
    w.opt(None);
    w.opt(Some(t2));
    w.at(t3);
    assert_eq!(w.due, Some(t2));

    // DisplayLink 优先且不回退定时器
    let mut dl = Wake::new(now);
    dl.animation_interval = Duration::from_millis(16);
    dl.use_display_link = true;
    dl.animate();
    assert!(dl.run_display_link);
    assert!(!dl.request_wayland_frame);
    assert!(!dl.redraw);
    assert!(dl.due.is_none());

    // Wayland 帧回调路径
    let mut wl = Wake::new(now);
    wl.animation_interval = Duration::from_millis(16);
    wl.use_wayland_callback = true;
    wl.animate_scrollbar(true);
    assert!(wl.request_wayland_frame);
    assert!(!wl.scrollbar_only_redraw);
    assert!(wl.due.is_none());

    // hold 过期但未在动画时仅请求局部补绘，不安排持续定时器
    let mut hold = Wake::new(now);
    hold.animation_interval = Duration::from_millis(16);
    hold.use_wayland_callback = true;
    hold.animate_scrollbar(false);
    assert!(!hold.request_wayland_frame);
    assert!(hold.scrollbar_only_redraw);
    assert!(hold.due.is_none());

    // 定时器回退路径
    let mut timer = Wake::new(now);
    timer.animation_interval = Duration::from_millis(16);
    timer.animate();
    assert!(timer.redraw);
    assert_eq!(timer.due, Some(now + Duration::from_millis(16)));
}

fn test_app_with_tab() -> TincApp {
    let mut app = TincApp::new_for_test();
    app.tabs_state.tabs.push(terminal::TermTab::new(
        1,
        Size {
            cols: 120,
            rows: 30,
            width: 0,
            height: 0,
        },
    ));
    app.tabs_state.split_layouts.push(layout::TabLayout::single(1));
    app.window_host.flags.ready = true;
    app.window_host.window_geometry.window_size = (1024.0, 768.0);
    app
}

#[test]
fn next_wake_pipeline_clears_motion_resizes_pane_and_unblocks_spinner() {
    let mut app = test_app_with_tab();
    let wide_cols = app.grid_size_for(app.active_pane_rect()).cols;
    app.tabs_state.tabs[0].size.cols = wide_cols;

    // 将基准时刻置于未来：`Instant::elapsed()` 对未来时刻饱和为 0，避免测试线程被抢占时
    // `has_other_transition_animation()` 误判动画过期，同时 `run_next_wake(now)` 仍按传入时刻确定性推进。
    let t0 = Instant::now() + Duration::from_secs(5);
    app.blink.at = t0 + Duration::from_secs(60);
    app.tabs_state.agent_panel.width = 240.0;
    app.tabs_state.agent_panel.open = true;
    app.tabs_state.agent_panel.motion = Some((0.0, t0));
    app.runtime_caches.probes.pending_connect_menu =
        Some(ui_state::PendingConnectPopup::Header(Rect::new(0.0, 0.0, 24.0, 24.0)));

    // 动画尚未结束：motion 保留、窗格列数不变，且 tick_spinner 被过渡动画抑制。
    let early = app.run_next_wake(t0 + Duration::from_millis(5));
    assert!(app.tabs_state.agent_panel.motion.is_some());
    assert_eq!(app.tabs_state.tabs[0].size.cols, wide_cols);
    assert!(!early.spinner_only_redraw);
    assert!(app.runtime_caches.timers.last_spinner_step.is_none());

    // 动画刚结束：tick_transition_animations 必须先清 motion 再调用 sync_terminal_sizes 缩窄窗格，
    // 且同一轮里 tick_spinner 立即解除抑制并记录步进。
    let done = app.run_next_wake(t0 + agent_panel::SIDEBAR_ANIM + Duration::from_millis(10));
    let expected_cols = app.grid_size_for(app.active_pane_rect()).cols;
    assert!(app.tabs_state.agent_panel.motion.is_none());
    assert!(expected_cols < wide_cols);
    assert_eq!(app.tabs_state.tabs[0].size.cols, expected_cols);
    assert!(done.redraw);
    assert!(done.spinner_only_redraw);
    assert!(app.runtime_caches.timers.last_spinner_step.is_some());
}

#[test]
fn next_wake_pipeline_hidden_window_stops_driver_and_restores_blink() {
    let mut app = test_app_with_tab();
    let now = Instant::now();
    app.runtime_caches
        .render_cache
        .window_cache
        .wayland_frame_callback = true;
    app.runtime_caches.render_cache.window_cache.occluded = true;
    app.tabs_state.agent_panel.motion = Some((0.0, now));
    app.blink.visible = false;
    app.blink.at = now + Duration::from_secs(60);

    let w = app.run_next_wake(now);
    assert!(!w.request_wayland_frame);
    assert!(!w.run_display_link);
    assert!(!w.redraw);
    assert!(!w.agent_status_only_redraw);
    assert!(app.blink.visible);
    assert!(w.blink_redraw);
    assert!(w.due.is_none());
}

#[test]
fn occluded_window_grants_ipc_credit_when_leased_and_holds_without_lease() {
    use crate::app::helper::should_grant_ipc_credit;
    use winc_pty::protocol::{Frame, FromHelper};

    // 1. 判定规则：仅在有传输连接、存在租约、未退出且窗口隐藏或窗格非当前活动标签时立即放行额度。
    assert!(should_grant_ipc_credit(true, true, true, false, true));
    assert!(should_grant_ipc_credit(true, false, false, false, true));
    assert!(!should_grant_ipc_credit(true, false, true, false, true));
    assert!(!should_grant_ipc_credit(true, true, true, false, false));
    assert!(!should_grant_ipc_credit(true, true, true, true, true));
    assert!(!should_grant_ipc_credit(false, true, true, false, true));

    // 2. 端到端状态检查：无传输连接时 `ipc_capture` 应续租但不误清空挂起的 `credit_due`。
    let mut app = test_app_with_tab();
    app.runtime_caches.render_cache.window_cache.occluded = true;
    let pane_id = app.tabs_state.tabs[0].id;

    let _ = app.handle_message(FromHelper::Frame {
        tab: pane_id,
        frame: Frame::default(),
    });
    assert!(app.tabs_state.tabs[0].credit_due);

    let _ = app.ipc_capture(Some(pane_id), 100, false);
    assert!(app.tabs_state.tabs[0].ipc_credit_until.is_some());
    assert!(
        app.tabs_state.tabs[0].credit_due,
        "must not drop pending credit_due when no transport is attached"
    );

    // 3. 租约过期后收到 Frame 应顺手清理 `ipc_credit_until` 为 None。
    app.tabs_state.tabs[0].ipc_credit_until = Some(Instant::now() - Duration::from_secs(1));
    let _ = app.handle_message(FromHelper::Frame {
        tab: pane_id,
        frame: Frame::default(),
    });
    assert!(app.tabs_state.tabs[0].ipc_credit_until.is_none());
}

#[test]
fn next_wake_pipeline_expires_multi_domain_timers_and_picks_earliest_due() {
    let mut app = test_app_with_tab();
    app.config = SharedConfig::new(winc_config::Config {
        theme: Some(winc_config::ThemeChoice::Dark),
        ui_animations: Some(false),
        ..Default::default()
    });
    let now = Instant::now();
    let earliest_due = now + Duration::from_millis(15);

    let (expired_tx, expired_rx) = mpsc::channel();
    let (live_tx, _live_rx) = mpsc::channel();
    app.runtime_caches.request_state.ipc_waiters.push(IpcWaiter {
        pane: 1,
        until: crate::ipc::WaitCondition::Done,
        baseline_block_id: None,
        deadline: now - Duration::from_millis(1),
        reply: expired_tx,
    });
    app.runtime_caches.request_state.ipc_waiters.push(IpcWaiter {
        pane: 1,
        until: crate::ipc::WaitCondition::Done,
        baseline_block_id: None,
        deadline: now + Duration::from_millis(40),
        reply: live_tx,
    });

    app.runtime_caches
        .approve_cooldowns
        .insert(1, now - Duration::from_millis(1));
    app.runtime_caches.approve_cooldowns.insert(2, earliest_due);

    app.tabs_state.header_state.toast.error = Some("expired".to_owned());
    app.tabs_state.header_state.toast.until = Some(now - Duration::from_millis(1));
    app.tabs_state.agent_panel.popover_leaving = Some((
        1,
        Rect::new(0.0, 0.0, 100.0, 100.0),
        now - agent_panel::POPUP_OUT - Duration::from_millis(10),
    ));

    app.tabs_state
        .pane_ui
        .bell_flashes
        .insert(1, now - crate::app::BELL_FLASH - Duration::from_millis(5));
    app.tabs_state
        .pane_ui
        .bell_flashes
        .insert(2, now - Duration::from_millis(5));

    app.runtime_caches.timers.pty_redraw_at = Some(now - Duration::from_millis(1));
    app.blink.at = now + Duration::from_secs(60);

    let w = app.run_next_wake(now);
    assert_eq!(
        expired_rx.try_recv().unwrap(),
        crate::ipc::json_error("wait_timeout")
    );
    assert_eq!(app.runtime_caches.request_state.ipc_waiters.len(), 1);
    assert!(!app.runtime_caches.approve_cooldowns.contains_key(&1));
    assert!(app.runtime_caches.approve_cooldowns.contains_key(&2));
    assert!(app.tabs_state.header_state.toast.error.is_none());
    assert!(app.tabs_state.agent_panel.popover_leaving.is_none());
    assert!(!app.tabs_state.pane_ui.bell_flashes.contains_key(&1));
    assert!(app.tabs_state.pane_ui.bell_flashes.contains_key(&2));
    assert!(app.runtime_caches.timers.pty_redraw_at.is_none());
    assert!(w.redraw);
    assert!(w.redraw_pty);
    assert_eq!(w.due, Some(earliest_due));
}

#[test]
fn next_wake_pipeline_spinner_respects_last_draw_for_indeterminate_bar() {
    let mut app = test_app_with_tab();
    let now = Instant::now();
    let last_draw = now - Duration::from_millis(10);
    app.settings.open = true;
    app.settings.page = settings::Page::About;
    app.settings.update_state = update::UpdateUiState::Checking;
    app.runtime_caches.render_cache.window_cache.last_draw = Some(last_draw);
    app.blink.at = now + Duration::from_secs(60);

    let first_due = last_draw + SPINNER_FRAME_INTERVAL;
    let w1 = app.run_next_wake(now);
    assert!(!w1.spinner_only_redraw);
    assert_eq!(w1.due, Some(first_due));

    let w2 = app.run_next_wake(first_due);
    assert!(w2.spinner_only_redraw);
    assert_eq!(w2.due, Some(first_due + SPINNER_FRAME_INTERVAL));
}

#[test]
fn next_wake_public_entry_runs_headlessly() {
    let mut app = test_app_with_tab();
    let deadline = Instant::now() + Duration::from_secs(5);
    app.blink.at = deadline + Duration::from_secs(60);
    app.runtime_caches.approve_cooldowns.insert(1, deadline);
    assert_eq!(app.next_wake(), Some(deadline));
}
