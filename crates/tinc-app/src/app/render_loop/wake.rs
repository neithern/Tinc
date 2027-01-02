//! 定时唤醒流水线与栈上 `Wake` 累加器（不增加 `TincApp` 字段）。

use crate::app::*;
use super::damage::{SPINNER_FRAME_INTERVAL, should_schedule_agent_anim_wake, tick_flash_map};

/// 栈上唤醒累加器：统一 deadline 取最小与 `DisplayLink` / Wayland 帧回调 / 定时器分支选择。
pub(super) struct Wake {
    pub(super) now: Instant,
    pub(super) due: Option<Instant>,
    pub(super) animation_interval: Duration,
    pub(super) animations: bool,
    pub(super) use_display_link: bool,
    pub(super) use_wayland_callback: bool,
    pub(super) run_display_link: bool,
    pub(super) request_wayland_frame: bool,
    pub(super) redraw: bool,
    pub(super) redraw_pty: bool,
    pub(super) scrollbar_only_redraw: bool,
    pub(super) spinner_only_redraw: bool,
    pub(super) agent_status_only_redraw: bool,
    pub(super) about_logo_damage: Option<Rect>,
    pub(super) blink_redraw: bool,
}

impl Wake {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            now,
            due: None,
            animation_interval: Duration::ZERO,
            animations: false,
            use_display_link: false,
            use_wayland_callback: false,
            run_display_link: false,
            request_wayland_frame: false,
            redraw: false,
            redraw_pty: false,
            scrollbar_only_redraw: false,
            spinner_only_redraw: false,
            agent_status_only_redraw: false,
            about_logo_damage: None,
            blink_redraw: false,
        }
    }

    /// 合并一个新的唤醒截止时刻（取最早者）。
    #[inline]
    pub(super) fn at(&mut self, time: Instant) {
        self.due = Some(self.due.map_or(time, |d| d.min(time)));
    }

    /// 若存在截止时刻则合并进 `due`。
    #[inline]
    pub(super) fn opt(&mut self, time: Option<Instant>) {
        if let Some(t) = time {
            self.at(t);
        }
    }

    /// 标记需要一次常规整帧/定时重绘。
    #[inline]
    pub(super) fn redraw(&mut self) {
        self.redraw = true;
    }

    /// 是否由 `DisplayLink` 或 Wayland 合成器帧回调驱动连续刷新。
    #[inline]
    pub(super) fn follows_refresh(&self) -> bool {
        self.use_display_link || self.use_wayland_callback
    }

    /// 记录本帧需要跟随硬件刷新 / 合成器帧回调推进。
    #[inline]
    pub(super) fn note_follows_refresh(&mut self) {
        if self.use_display_link {
            self.run_display_link = true;
        } else {
            self.request_wayland_frame = true;
        }
    }

    /// 请求一帧连续过渡动画：优先 `DisplayLink` / Wayland 帧回调，其余按刷新间隔定时重绘。
    pub(super) fn animate(&mut self) {
        if self.use_display_link {
            self.run_display_link = true;
        } else if self.use_wayland_callback {
            self.request_wayland_frame = true;
        } else {
            self.at(self.now + self.animation_interval);
            self.redraw = true;
        }
    }

    /// 请求一帧滚动条动画或 hold 过期补绘（保持非刷新回调平台仅重绘滚动条局部脏区）。
    pub(super) fn animate_scrollbar(&mut self, scrollbar_animating: bool) {
        if scrollbar_animating && self.use_display_link {
            self.run_display_link = true;
        } else if scrollbar_animating && self.use_wayland_callback {
            self.request_wayland_frame = true;
        } else {
            self.scrollbar_only_redraw = true;
            if scrollbar_animating {
                self.at(self.now + self.animation_interval);
            }
        }
    }
}

impl TincApp {
    /// 返回下次需要唤醒的时刻（光标闪烁、光标沉降、拖选自动滚动、IPC 等待超时等）。
    ///
    /// 各 `tick_*` 严格保持原有顺序依赖（如先清 `agent_panel.motion` 再 `sync_terminal_sizes`、
    /// 转菊花判定在 tooltip/flash 之前、hidden 判定收口动画驱动）。
    pub fn next_wake(&mut self) -> Option<Instant> {
        let w = self.run_next_wake(Instant::now());
        self.dispatch_wake_redraw(&w);
        w.due
    }

    /// 执行有序 `tick_*` 定时唤醒流水线（不派发重绘），便于单测传入确定性 `now` 验证顺序与状态收口。
    pub(super) fn run_next_wake(&mut self, now: Instant) -> Wake {
        let mut w = Wake::new(now);

        self.tick_renderer_purgeable(&mut w);
        self.tick_ipc_waiters(&mut w);
        self.tick_pending_ssh_drops(&mut w);
        self.tick_agent_panel_inval(&mut w);
        self.tick_approve_cooldowns(&mut w);
        self.tick_toast(&mut w);
        let scrollbar_hold_expired = self.tick_scrollbar_holds(&mut w);
        self.tick_upload_progress(&mut w);
        self.tick_retry_redraw(&mut w);
        self.tick_window_frame_and_saves(&mut w);
        self.tick_select_auto_scroll(&mut w);
        self.tick_transition_animations(&mut w, scrollbar_hold_expired);
        self.tick_spinner(&mut w);

        let hidden = self.is_hidden();
        self.tick_about_logo(&mut w, hidden);
        self.tick_agent_status_anim(&mut w);
        self.tick_tooltip_and_flashes(&mut w);
        self.settle_refresh_driver(&mut w, hidden);
        self.tick_find(&mut w);
        self.tick_tab_settle(&mut w);
        self.tick_pty_and_scroll_redraw(&mut w);
        self.tick_blink(&mut w, hidden);

        if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
            perf.maybe_report(w.now);
        }
        w
    }

    fn tick_renderer_purgeable(&mut self, w: &mut Wake) {
        if let Some(renderer) = self.window_host.renderer.as_mut() {
            let mut next = renderer.purgeable_at();
            if next.is_some_and(|time| w.now >= time) {
                renderer.make_idle_purgeable();
                next = renderer.purgeable_at();
            }
            w.opt(next);
        }
    }

    fn tick_ipc_waiters(&mut self, w: &mut Wake) {
        if !self.runtime_caches.request_state.ipc_waiters.is_empty() {
            // 原地移除超时项；没有超时时不分配也不重排整个队列。
            let mut i = 0;
            while i < self.runtime_caches.request_state.ipc_waiters.len() {
                let deadline = self.runtime_caches.request_state.ipc_waiters[i].deadline;
                if w.now >= deadline {
                    let waiter = self.runtime_caches.request_state.ipc_waiters.swap_remove(i);
                    let _ = waiter.reply.send(crate::ipc::json_error("wait_timeout"));
                } else {
                    w.at(deadline);
                    i += 1;
                }
            }
        }
    }

    fn tick_pending_ssh_drops(&mut self, w: &mut Wake) {
        if let Some(at) = self
            .runtime_caches
            .pending_ssh_drops
            .as_ref()
            .map(|batch| batch.due)
        {
            if w.now >= at {
                self.flush_pending_ssh_drops();
                w.redraw();
            } else {
                w.at(at);
            }
        }
    }

    fn tick_agent_panel_inval(&mut self, w: &mut Wake) {
        if let Some(at) = self.runtime_caches.agent_panel_inval_due {
            if w.now >= at {
                self.runtime_caches.agent_panel_inval_due = None;
                self.invalidate_agent_panel_cache();
                self.runtime_caches.last_agent_panel_frame_inval = Some(w.now);
                let outcome = self.sync_agent_snapshots();
                if outcome.needs_redraw(
                    self.tabs_state.agent_panel.open
                        || self.tabs_state.agent_panel.popover_anchor.is_some(),
                ) {
                    self.try_queue_visual_diff();
                }
            } else {
                w.at(at);
            }
        }
    }

    fn tick_approve_cooldowns(&mut self, w: &mut Wake) {
        if !self.runtime_caches.approve_cooldowns.is_empty() {
            let before = self.runtime_caches.approve_cooldowns.len();
            self.runtime_caches
                .approve_cooldowns
                .retain(|_, &mut until| w.now < until);
            if self.runtime_caches.approve_cooldowns.len() != before {
                w.redraw();
            }
            w.opt(self.runtime_caches.approve_cooldowns.values().copied().min());
        }
    }

    fn tick_toast(&mut self, w: &mut Wake) {
        if self.tabs_state.header_state.toast.error.is_some() && !self.tabs_state.tabs.is_empty() {
            // 带恢复动作的 Toast 不自动消失（包括 OSC 52 写入许可这类 Info 级提示），
            // 避免 6–20 秒后唯一入口丢失；用户执行动作、点关闭或后续提示替换时再清除。
            let persistent_action = self.tabs_state.header_state.toast.action.is_some();
            if !persistent_action {
                let hovered_toast = matches!(
                    self.tabs_state.header_state.hover_state.hover,
                    Some(HeaderHit::Toast | HeaderHit::DismissError | HeaderHit::ErrorAction)
                );
                let until = self
                    .tabs_state
                    .header_state
                    .toast
                    .until
                    .get_or_insert_with(|| w.now + Duration::from_secs(6));
                if hovered_toast {
                    let min_until = w.now + Duration::from_secs(2);
                    if *until < min_until {
                        *until = min_until;
                    }
                    let next = *until;
                    w.at(next);
                } else if w.now >= *until {
                    self.dismiss_notice();
                    w.redraw();
                } else {
                    let next = *until;
                    w.at(next);
                }
            }
        } else if self.tabs_state.header_state.toast.error.is_none() {
            self.tabs_state.header_state.toast.until = None;
            self.tabs_state.header_state.toast.action = None;
        }
        if self.tabs_state.agent_panel.pending_discovered_agent.is_some()
            && self.try_show_pending_discovered_agent()
        {
            w.redraw();
        }
    }

    fn tick_scrollbar_holds(&mut self, w: &mut Wake) -> bool {
        w.animations = self.animations_enabled();
        let expired = self
            .runtime_caches
            .render_cache
            .scrollbars
            .expire_holds(w.now, w.animations);
        w.opt(self.runtime_caches.render_cache.scrollbars.next_hold_wake());
        expired
    }

    fn tick_upload_progress(&mut self, w: &mut Wake) {
        if let Some(up) = &self.transport_state.paste_state.upload_progress {
            if !up.visible() {
                let show_at = up.started_at + paste::PROGRESS_SHOW_DELAY;
                if w.now >= show_at {
                    w.redraw();
                } else {
                    w.at(show_at);
                }
            } else if self.runtime_caches.render_cache.toast_damage_rect.is_none()
                && !self.tabs_state.tabs.is_empty()
            {
                // 延迟显现期刚过且尚未绘制过上传卡片（含关闭动效模式），确保首次立即显示。
                w.redraw();
            }
        }
    }

    fn tick_retry_redraw(&mut self, w: &mut Wake) {
        if let Some(at) = self.runtime_caches.timers.retry_redraw_at {
            if w.now >= at {
                self.runtime_caches.timers.retry_redraw_at = None;
                if self.window_host.flags.dirty {
                    if !self.is_hidden()
                        && let Some(window) = &self.window_host.window
                    {
                        window.request_redraw();
                    }
                } else {
                    w.redraw();
                }
            } else {
                w.at(at);
            }
        }
    }

    fn tick_window_frame_and_saves(&mut self, w: &mut Wake) {
        if let Some(at) = self.runtime_caches.timers.frame_due {
            if w.now >= at {
                self.runtime_caches.timers.frame_due = None;
                self.note_window_frame();
                self.mark_state_dirty();
            } else {
                w.at(at);
            }
        }

        if let Some(at) = self.runtime_caches.timers.state_save_due {
            if w.now >= at {
                self.runtime_caches.timers.state_save_due = None;
                if !self.tabs_state.tabs.is_empty() {
                    self.save_state();
                }
            } else {
                w.at(at);
            }
        }

        w.opt(self.tab_number_hints_tick(w.now));
        if let Some(at) = self.runtime_caches.timers.config_save_due {
            if w.now >= at {
                self.runtime_caches.timers.config_save_due = None;
                // 权威配置由外壳在合并设置后统一原子落盘；窗口防抖计时器只做清理，
                // 不再用本窗口快照写 config.json（否则会覆盖其他窗口已合并的字段）。
            } else {
                w.at(at);
            }
        }

        w.opt(self.poll_deferred_tab_spawns(w.now));
        w.opt(self.hold_terminal_preedit(w.now));

        if let Some(at) = self.runtime_caches.timers.prefs_save_due {
            if w.now >= at {
                self.runtime_caches.timers.prefs_save_due = None;
                // 偏好/`hc` 与 Config 同属外壳权威快照；窗口本地不再整节写盘（见 prefs.rs）。
            } else {
                w.at(at);
            }
        }
    }

    fn tick_select_auto_scroll(&mut self, w: &mut Wake) {
        if matches!(self.pointer.drag, Drag::Select)
            && let Some(at) = self.runtime_caches.timers.auto_scroll_at
        {
            if w.now >= at {
                let grid = self.grid_rect_for(self.active_pane_rect());
                let (mx, my) = self.pointer.input_state.mouse;
                let delta = if my < grid.y {
                    ((grid.y - my) / self.theme_state.fonts.terminal_line_height.max(1.0))
                        .clamp(1.0, 5.0)
                } else if my > grid.bottom() {
                    -((my - grid.bottom()) / self.theme_state.fonts.terminal_line_height.max(1.0))
                        .clamp(1.0, 5.0)
                } else {
                    0.0
                };
                if delta.abs() > 0.0 {
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        let (pos, _) = tab.scroll_position();
                        tab.set_scroll_position(pos + f64::from(delta));
                    }
                    if let Some(point) = self.point_at(mx, my.clamp(grid.y, grid.bottom()))
                        && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
                        && let Some(sel) = &mut tab.selection
                    {
                        sel.head = point;
                    }
                    self.fetch_missing_history();
                    let next = w.now + Duration::from_millis(40);
                    self.runtime_caches.timers.auto_scroll_at = Some(next);
                    w.at(next);
                    w.redraw();
                } else {
                    self.runtime_caches.timers.auto_scroll_at = None;
                }
            } else {
                w.at(at);
            }
        }
    }

    fn tick_transition_animations(&mut self, w: &mut Wake, scrollbar_hold_expired: bool) {
        w.animation_interval = self.frame_interval();
        if self.settings.settle_animations() {
            w.redraw();
        }
        w.use_display_link = self.has_display_link();
        w.use_wayland_callback = !w.use_display_link && self.waits_for_wayland_callback();
        w.run_display_link = self.runtime_caches.timers.pty_pending_redraw;

        let mut anim_running = false;
        if let Some((_, at)) = self.tabs_state.agent_panel.motion {
            if !w.animations || w.now.duration_since(at) >= agent_panel::SIDEBAR_ANIM {
                self.tabs_state.agent_panel.motion = None;
                self.sync_terminal_sizes();
                w.redraw();
            } else {
                anim_running = true;
            }
        }

        if self.expire_finished_leaving(w.now) {
            w.redraw();
        }
        let scrollbar_animating =
            w.animations && self.runtime_caches.render_cache.scrollbars.has_active_animation();
        if w.animations && (self.has_active_popup_animation() || self.settings.has_active_animation())
        {
            anim_running = true;
        }
        if scrollbar_animating || scrollbar_hold_expired {
            w.animate_scrollbar(scrollbar_animating);
        }
        if anim_running {
            w.animate();
        }
    }

    /// 转菊花采用 CPUI 步进节拍（8 步/圈、每步 125ms），只在步进边界重绘；
    /// 不确定进度条保持连续扫过（约 30fps）。若已有过渡动画/DisplayLink 帧在刷新则不叠加独立定时。
    fn tick_spinner(&mut self, w: &mut Wake) {
        if self.has_active_spinner_animation()
            && !self.has_active_transition_animation()
            && !w.run_display_link
            && !w.request_wayland_frame
            && self.runtime_caches.timers.pty_redraw_at.is_none()
        {
            let targets = self.spinner_targets();
            let activity = &self.runtime_caches.render_cache.activity;
            if targets.spinner_icon() {
                let step = activity.spinner_step(w.now);
                if self.runtime_caches.timers.last_spinner_step != Some(step) {
                    w.spinner_only_redraw = true;
                    self.runtime_caches.timers.last_spinner_step = Some(step);
                }
                w.at(activity.next_spinner_turn(w.now));
            }
            if targets.indeterminate_bar() {
                let delay = w.animation_interval.max(SPINNER_FRAME_INTERVAL);
                let next = self
                    .runtime_caches
                    .render_cache
                    .window_cache
                    .last_draw
                    .map_or(w.now, |last| last + delay);
                if w.now >= next {
                    w.spinner_only_redraw = true;
                    w.at(w.now + delay);
                } else {
                    w.at(next);
                }
            }
        }
    }

    fn tick_about_logo(&mut self, w: &mut Wake, hidden: bool) {
        if self.settings.open && self.settings.about_logo_at.is_some() {
            if !w.animations || self.settings.about_logo_build().is_none() {
                self.settings.about_logo_at = None;
                w.redraw();
            } else if self.window_host.flags.focused
                && !hidden
                && let Some(logo_rect) = crate::view::about_logo_rect(self)
                && let Some(delay) = self.settings.about_logo_next_delay()
            {
                let next = self
                    .runtime_caches
                    .render_cache
                    .window_cache
                    .last_draw
                    .map_or(w.now, |last| last + delay);
                if w.now >= next {
                    w.about_logo_damage = Some(logo_rect);
                    w.at(w.now + delay);
                } else {
                    w.at(next);
                }
            }
        }
    }

    fn tick_agent_status_anim(&mut self, w: &mut Wake) {
        if should_schedule_agent_anim_wake(
            w.animations,
            self.window_host.flags.focused,
            self.is_minimized(),
            self.runtime_caches.render_cache.window_cache.occluded,
            self.has_visible_animated_agent_status(),
        ) {
            let delay = agent_panel::agent_status_anim_interval(self.window_host.flags.focused);
            let next = self
                .runtime_caches
                .render_cache
                .window_cache
                .last_draw
                .map_or(w.now, |last| last + delay);
            if w.now >= next {
                w.agent_status_only_redraw = true;
                w.at(w.now + delay);
            } else {
                w.at(next);
            }
        }
    }

    fn tick_tooltip_and_flashes(&mut self, w: &mut Wake) {
        if matches!(self.pointer.drag, Drag::None) {
            if let Some(since) = self.tabs_state.header_state.hover_state.tooltip.since {
                let show_at = since + TOOLTIP_DELAY;
                if w.now < show_at {
                    w.at(show_at);
                } else {
                    if !self.tabs_state.header_state.hover_state.tooltip.shown {
                        self.tabs_state.header_state.hover_state.tooltip.shown = true;
                        w.redraw();
                    }
                    if self.tooltip_opacity() < 1.0 {
                        w.animate();
                    }
                }
            }
            if let Some((_, _, _, at)) = &self.tabs_state.header_state.hover_state.tooltip.leaving {
                if !w.animations || w.now.duration_since(*at) >= TOOLTIP_FADE {
                    self.tabs_state.header_state.hover_state.tooltip.leaving = None;
                    w.redraw();
                } else {
                    w.animate();
                }
            }
        }
        let follows_refresh = w.follows_refresh();
        for (map, duration) in [
            (&mut self.tabs_state.pane_ui.external_writes, EXTERNAL_WRITE_FLASH),
            (&mut self.tabs_state.pane_ui.bell_flashes, BELL_FLASH),
        ] {
            let (r, needs_refresh, exp) = tick_flash_map(
                map,
                duration,
                w.now,
                w.animation_interval,
                w.animations,
                follows_refresh,
            );
            w.redraw |= r;
            if needs_refresh {
                w.note_follows_refresh();
            }
            w.opt(exp);
        }
    }

    fn settle_refresh_driver(&mut self, w: &mut Wake, hidden: bool) {
        if hidden {
            w.run_display_link = false;
            w.request_wayland_frame = false;
        }
        if w.use_display_link {
            self.set_display_link_running(w.run_display_link);
            if w.run_display_link && !self.has_display_link() {
                w.at(w.now + w.animation_interval);
                w.redraw();
            }
        } else if w.request_wayland_frame {
            w.redraw();
        }
    }

    fn tick_find(&mut self, w: &mut Wake) {
        if let Some(find) = &self.tabs_state.search_state.find {
            let needs_tick = find.scan.is_some()
                || (find.stale && find.refreshed.is_none_or(|t| w.now >= t + FIND_REFRESH));
            if needs_tick {
                let (find_changed, more) = self.find_tick();
                if find_changed {
                    w.redraw();
                }
                if more {
                    w.at(w.now + Duration::from_millis(1));
                }
            }
            if let Some(find) = &self.tabs_state.search_state.find
                && find.scan.is_none()
                && find.stale
            {
                w.at(find.refreshed.map_or(w.now, |t| t + FIND_REFRESH));
            }
        }
    }

    fn tick_tab_settle(&mut self, w: &mut Wake) {
        for tab in &mut self.tabs_state.tabs {
            if let Some(at) = tab.settle.map(|t| t + SETTLE) {
                if w.now >= at {
                    tab.settle = None;
                    w.redraw();
                } else {
                    w.at(at);
                }
            }
        }
    }

    fn tick_pty_and_scroll_redraw(&mut self, w: &mut Wake) {
        if let Some(at) = self.runtime_caches.timers.pty_redraw_at {
            if w.now >= at {
                self.runtime_caches.timers.pty_redraw_at = None;
                w.redraw_pty = true;
            } else {
                w.at(at);
            }
        }

        // 高频滚动合帧到期：按累计类别统一分发一次重绘（若已有其它待绘请求则并入该帧）。
        if let Some(at) = self.runtime_caches.timers.scroll_redraw_at {
            if w.now >= at {
                self.runtime_caches.timers.scroll_redraw_at = None;
                if let Some(kind) = self.runtime_caches.timers.scroll_pending.take() {
                    self.dispatch_scroll_redraw(kind);
                }
            } else {
                w.at(at);
            }
        }
    }

    fn tick_blink(&mut self, w: &mut Wake, hidden: bool) {
        let needs_blink = self.window_host.flags.focused
            && !hidden
            && match self.focus {
                Focus::Terminal => {
                    !self.settings.open
                        && self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| {
                            t.cursor.visible
                                && t.ended.is_none()
                                && self.terminal_cursor(t.cursor).1
                        })
                }
                Focus::Find
                | Focus::CommandPalette
                | Focus::Rename
                | Focus::InlineAgent
                | Focus::SettingsField(_) => true,
                Focus::AgentPanel | Focus::ShortcutRecord => false,
            };
        if needs_blink {
            if w.now >= self.blink.at {
                self.blink.visible = !self.blink.visible;
                self.blink.at = w.now + BLINK;
                w.blink_redraw = true;
            }
            w.at(self.blink.at);
        } else if !self.blink.visible {
            self.blink.visible = true;
            w.blink_redraw = true;
        }
    }

    fn dispatch_wake_redraw(&mut self, w: &Wake) {
        if w.redraw_pty {
            self.request_redraw_with(perf::RedrawCause::Pty);
        } else if w.redraw {
            self.request_redraw_with(perf::RedrawCause::Timer);
        } else if w.scrollbar_only_redraw
            || w.spinner_only_redraw
            || w.agent_status_only_redraw
            || w.about_logo_damage.is_some()
        {
            let mut combined = frame_damage::FrameDamage::None;
            if w.blink_redraw {
                let blink_rects = self.blink.rects.borrow();
                if blink_rects.is_empty() {
                    combined.mark_full();
                } else {
                    for &rect in blink_rects.iter() {
                        combined.add_rect(rect);
                    }
                }
            }
            if w.scrollbar_only_redraw {
                if !self.has_blocking_overlay_for_partial_damage()
                    && let Some(rects) = self
                        .runtime_caches
                        .render_cache
                        .scrollbars
                        .active_animation_damage_rects()
                {
                    for &rect in rects.iter() {
                        combined.add_rect(rect);
                    }
                } else {
                    combined.mark_full();
                }
            }
            if w.spinner_only_redraw && !self.collect_spinner_damage(&mut combined) {
                combined.mark_full();
            }
            if w.agent_status_only_redraw && !self.add_agent_status_damage(&mut combined) {
                combined.mark_full();
            }
            if let Some(logo_rect) = w.about_logo_damage {
                if !self.partial_blocked_for_scope() {
                    combined.add_rect(logo_rect);
                } else {
                    combined.mark_full();
                }
            }
            match combined {
                frame_damage::FrameDamage::Partial(rects) => {
                    self.request_damage_rects(rects.as_slice());
                }
                frame_damage::FrameDamage::Full => {
                    self.request_redraw_with(perf::RedrawCause::Timer);
                }
                frame_damage::FrameDamage::None => {}
            }
        } else if w.blink_redraw {
            self.request_redraw_inner(perf::RedrawCause::Timer, true, false);
        }
    }
}
