//! 帧调度、VSync `DisplayLink`、界面重绘与定时唤醒循环。

use super::*;

impl TincApp {
    /// 收取 X11 XIM 产生的输入法事件（组字、提交与未被输入法消费的按键）并分发（对齐 Winc `poll_xim`）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn poll_xim(&mut self) {
        let Some(window) = self.window_host.window.clone() else {
            return;
        };
        for event in crate::x11::xim::take_events(&window) {
            match event {
                crate::x11::xim::XimEvent::Ime(winit::event::Ime::Preedit(text, cursor)) => {
                    self.on_ime_preedit(&text, cursor);
                }
                crate::x11::xim::XimEvent::Ime(winit::event::Ime::Commit(text)) => {
                    self.on_ime_commit(&text);
                }
                crate::x11::xim::XimEvent::Ime(_) => {}
                crate::x11::xim::XimEvent::Key(key) => {
                    self.on_key(&key);
                }
            }
        }
    }

    /// 标记需要重绘并唤醒系统窗口。
    pub fn request_redraw(&mut self) {
        self.request_redraw_with(perf::RedrawCause::Other);
    }

    pub(super) fn request_redraw_with(&mut self, cause: perf::RedrawCause) {
        self.request_redraw_inner(cause, false);
    }

    /// 仅因光标闪烁翻转请求局部重绘；若本帧已有其他重绘请求，保持整帧重绘。
    fn request_blink_redraw(&mut self) {
        self.request_redraw_inner(perf::RedrawCause::Timer, true);
    }

    fn request_redraw_inner(&mut self, cause: perf::RedrawCause, blink_only: bool) {
        let Some(window) = &self.window_host.window else {
            return;
        };
        let was_dirty = self.window_host.flags.dirty;
        if !blink_only {
            self.blink.only_redraw = false;
            if matches!(cause, perf::RedrawCause::Pty) {
                self.settings.invalidate_backdrop_pty(Instant::now());
            } else {
                self.runtime_caches.timers.pty_redraw_at = None;
            }
        }
        if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
            perf.record_request(was_dirty, cause);
        }
        if was_dirty {
            return;
        }
        self.blink.only_redraw = blink_only;
        self.window_host.flags.dirty = true;
        if !self.is_hidden() {
            window.request_redraw();
        }
    }

    /// 记录一处参与闪烁的光标矩形（完整帧期间由 `view::fields` 调用，供 `damage_next_frame` 局部重绘）。
    pub(crate) fn note_blink_rect(&self, rect: Rect) {
        if !self.blink.only_redraw && rect.w > 0.0 && rect.h > 0.0 {
            self.blink.rects.borrow_mut().push(rect.inset(-1.0, -1.0));
        }
    }

    /// 按当前显示器刷新率刷新缓存帧间隔（30–120Hz，未检测到时默认 60Hz）。
    pub(crate) fn refresh_frame_interval(&mut self) {
        let mhz = self
            .window_host.window
            .as_ref()
            .and_then(|w| w.current_monitor())
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|v| v.clamp(30_000, 120_000));
        self.runtime_caches.render_cache.window_cache.frame_interval = match mhz {
            Some(rate) => Duration::from_nanos(1_000_000_000_000 / u64::from(rate)),
            None => Duration::from_micros(16_667),
        };
    }

    /// 返回已缓存的显示器目标帧间隔。
    fn frame_interval(&self) -> Duration {
        self.runtime_caches.render_cache.window_cache.frame_interval
    }

    /// 返回纯 PTY 突发输出合并使用的帧间隔（高刷屏上限 60Hz，低刷屏保持原生刷新率）。
    fn pty_frame_interval(&self) -> Duration {
        pty_frame_interval_for(self.frame_interval())
    }

    /// 是否启用界面动画（同时尊重应用配置与 macOS 系统「减弱动态效果」）。
    pub(crate) fn animations_enabled(&self) -> bool {
        if self.config.ui_animations == Some(false) {
            return false;
        }
        #[cfg(target_os = "macos")]
        if crate::macos::reduce_motion() {
            return false;
        }
        true
    }

    /// 是否存在可用的硬件 `VSync` 显示链接（采用懒初始化：首次启动动画或高刷合并时再创建）。
    fn has_display_link(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.window_host.window.is_some() && !self.window_host.platform_state.display_link_unavailable
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// 同步缓存的窗口最小化状态（仅在窗口生命周期事件与绘制入口刷新，避免 `about_to_wait` 频繁查询 `AppKit`）。
    pub(crate) fn refresh_minimized(&mut self) {
        self.runtime_caches.render_cache.window_cache.minimized = self
            .window_host.window
            .as_ref()
            .is_some_and(|w| w.is_minimized() == Some(true));
    }

    /// 返回已缓存的窗口最小化状态。
    pub(super) fn is_minimized(&self) -> bool {
        self.runtime_caches.render_cache.window_cache.minimized
    }

    /// 窗口是否完全不可见（最小化或被其他窗口完全遮挡）。
    pub(crate) fn is_hidden(&self) -> bool {
        self.is_minimized() || self.runtime_caches.render_cache.window_cache.occluded
    }

    /// 回收当前窗口的渲染离屏与排版临时缓存（窗口完全遮挡、最小化或下拉终端收起时调用）。
    pub(crate) fn release_offscreen_caches(&mut self) {
        self.settings.invalidate_backdrop();
        self.runtime_caches.render_cache.text_cache.borrow_mut().release();
        if self.window_host.flags.is_settings_window || self.settings.open {
            crate::view::clear_about_logo_caches();
        }
    }

    /// 响应系统窗口遮挡状态变化：完全遮挡时立即停止 `DisplayLink`（0 FPS）并回收离屏缓存，重新可见时按需重绘。
    pub(crate) fn on_occluded(&mut self, occluded: bool) {
        let was_occluded = self.runtime_caches.render_cache.window_cache.occluded;
        self.runtime_caches.render_cache.window_cache.occluded = occluded;
        self.refresh_minimized();
        if occluded {
            self.set_display_link_running(false);
            self.release_offscreen_caches();
        } else if should_redraw_on_unoccluded(
            was_occluded,
            self.is_minimized(),
            self.window_host.flags.dirty || self.runtime_caches.timers.pty_pending_redraw,
            self.has_active_animation()
                || (self.animations_enabled() && self.has_animated_agent_status()),
        ) {
            self.window_host.flags.dirty = false;
            self.runtime_caches.timers.pty_pending_redraw = false;
            self.request_redraw();
        }
    }

    pub(super) fn set_display_link_running(&mut self, running: bool) {
        #[cfg(target_os = "macos")]
        {
            if !running {
                if self.window_host.platform_state.display_link_running {
                    self.window_host.platform_state.display_link_running = false;
                    if let Some(link) = &mut self.window_host.platform_state.display_link {
                        link.set_running(false);
                    }
                }
                return;
            }
            if self.window_host.platform_state.display_link.is_none()
                && !self.window_host.platform_state.display_link_unavailable
                && let Some(window) = &self.window_host.window
            {
                let redraw_win = Arc::clone(window);
                self.window_host.platform_state.display_link = crate::macos::DisplayLink::new(window, move || {
                    redraw_win.request_redraw();
                });
                if self.window_host.platform_state.display_link.is_none() {
                    self.window_host.platform_state.display_link_unavailable = true;
                }
            }
            if let Some(link) = &mut self.window_host.platform_state.display_link
                && !self.window_host.platform_state.display_link_running
            {
                self.window_host.platform_state.display_link_running = true;
                link.set_running(true);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = running;
    }

    /// 浮层小网格与 Toast（消息 / 上传进度）是否正在播放进出场动效。
    ///
    /// 供 [`Self::has_active_animation`] 与 [`Self::next_wake`] 共用，避免帧调度与
    /// `DisplayLink` 判定失步；额外保留 20ms 尾帧缓冲以确保终帧落到最终状态。
    fn has_active_popup_animation(&self) -> bool {
        let settle = Duration::from_millis(20);
        let entering = [
            self.tabs_state.agent_panel.popover_entered.map(|(_, at)| at),
            self.tabs_state.agent_panel.session_history.entered_at,
            self.tabs_state.header_state.toast.error.is_some().then_some(self.tabs_state.header_state.toast.entered).flatten(),
            self.tabs_state.header_state.toolbar_entered.map(|(_, at)| at),
        ];
        let leaving = [
            self.tabs_state.agent_panel.popover_leaving.map(|(_, _, at)| at),
            self.tabs_state.header_state.toast.leaving.as_ref().map(|(_, _, _, at)| *at),
            self.tabs_state.header_state.toolbar_leaving.map(|(_, at)| at),
        ];
        let card_in = self
            .tabs_state
            .search_state
            .command_palette
            .as_ref()
            .is_some_and(|p| p.motion.is_entering(settle))
            || self
                .window_host
                .confirm
                .as_ref()
                .is_some_and(|c| c.motion.is_entering(settle));
        let card_out = self
            .tabs_state
            .search_state
            .command_palette_leaving
            .as_ref()
            .is_some_and(|g| g.is_active(settle))
            || self
                .window_host
                .confirm_leaving
                .as_ref()
                .is_some_and(|g| g.is_active(settle));
        card_in
            || card_out
            || entering
            .into_iter()
            .flatten()
            .any(|at| at.elapsed() < agent_panel::POPUP_IN + settle)
            || leaving
                .into_iter()
                .flatten()
                .any(|at| at.elapsed() < agent_panel::POPUP_OUT + settle)
            || self
                .transport_state.paste_state.upload_progress
                .as_deref()
                .and_then(paste::UploadProgress::visible_elapsed)
                .is_some_and(|vis| vis < agent_panel::POPUP_IN + settle)
    }

    /// 当前窗口是否正显示按需后台探测转菊花或不确定态进度条（仅窗口未隐藏且实际可见时驱动动画，避免后台窗口空转）。
    fn has_visible_probe_spinner(&self) -> bool {
        if self.is_hidden() {
            return false;
        }
        let settings_visible = self.window_host.flags.is_settings_window || self.settings.open;
        let searching = self.settings.searching();
        #[cfg(target_os = "macos")]
        let shell_cmd_busy = self.settings.shell_command_busy;
        #[cfg(not(target_os = "macos"))]
        let shell_cmd_busy = false;
        let integration_busy = self.settings.hc_installing || shell_cmd_busy;
        let indeterminate_download = matches!(
            self.settings.update_state,
            update::UpdateUiState::Downloading {
                total: None,
                installing: false,
                ..
            }
        );
        let about_indeterminate = indeterminate_download
            || matches!(self.settings.update_state, update::UpdateUiState::Checking);
        let toast_indeterminate = indeterminate_download
            && self.tabs_state.header_state.toast.error.is_some()
            && self.tabs_state.header_state.toast.tag == NoticeTag::UpdateDownload
            && self.tabs_state.header_state.toast.action.is_none()
            && self.tabs_state.header_state.toast.level == NoticeLevel::Info;
        let indeterminate_upload = self
            .transport_state
            .paste_state
            .upload_progress
            .as_deref()
            .is_some_and(|up| up.total == 0 && up.visible_elapsed().is_some());
        self.runtime_caches.probes.pending_connect_menu.is_some()
            || (self.runtime_caches.probes.agents_probe_started_at.is_some()
                && (self.runtime_caches.probes.pending_new_agent_tab_menu.is_some()
                    || self
                        .tabs_state.agent_panel.inline_agent
                        .active
                        .as_ref()
                        .is_some_and(|p| p.target_agent.is_none())
                    || (settings_visible && self.settings.page == settings::Page::Agent)))
            || (settings_visible
                && integration_busy
                && (self.settings.page == settings::Page::Integration || searching))
            || (settings_visible
                && !self.settings.installing_agents.is_empty()
                && (self.settings.page == settings::Page::Agent || searching))
            || (settings_visible
                && about_indeterminate
                && (self.settings.page == settings::Page::About || searching))
            || toast_indeterminate
            || indeterminate_upload
    }

    /// 当前是否有需要逐帧推进的 UI 动画（用于决定是否保持 `DisplayLink` 运行）。
    fn has_active_animation(&self) -> bool {
        if !self.animations_enabled() {
            return false;
        }

        if matches!(self.pointer.drag, Drag::None) {
            if self
                .tabs_state.header_state.hover_state.tooltip
                .leaving
                .as_ref()
                .is_some_and(|(_, _, _, at)| at.elapsed() < TOOLTIP_FADE)
            {
                return true;
            }
            if self
                .tabs_state.header_state.hover_state.tooltip
                .since
                .is_some_and(|s| s.elapsed() >= TOOLTIP_DELAY && self.tooltip_opacity() < 1.0)
            {
                return true;
            }
        }
        if self
            .tabs_state.agent_panel
            .motion
            .is_some_and(|(_, at)| at.elapsed() < agent_panel::SIDEBAR_ANIM)
            || self.has_active_popup_animation()
            || self.has_visible_probe_spinner()
            || self.runtime_caches.render_cache.scrollbars.has_active_animation()
        {
            return true;
        }
        if self
            .tabs_state.pane_ui.external_writes
            .values()
            .any(|at| at.elapsed() < EXTERNAL_WRITE_FLASH)
            || self
                .tabs_state.pane_ui.bell_flashes
                .values()
                .any(|at| at.elapsed() < BELL_FLASH)
        {
            return true;
        }
        false
    }

    /// 调整 macOS 红绿灯按钮位置使其在顶栏中垂直居中，并按窗口更新红绿灯右沿偏移。
    pub(crate) fn place_traffic_lights(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(lights) = &self.window_host.platform_state.traffic_lights {
            let zoom = f64::from(self.config.ui_zoom.unwrap_or(100)) / 100.0;
            lights.set_zoom(zoom);
            lights.place();
        }
    }

    /// 按刷新率合并高频 PTY 输出重绘；空闲首帧立即绘制以保持输入零延迟。
    pub(super) fn schedule_pty_redraw(&mut self) {
        let now = Instant::now();
        if self.window_host.flags.dirty {
            self.settings.invalidate_backdrop_pty(now);
            return;
        }
        if let Some(last) = self.runtime_caches.render_cache.window_cache.last_draw {
            let next = last + self.pty_frame_interval();
            if now < next {
                self.settings.invalidate_backdrop_pty(now);
                if self.has_display_link() {
                    self.runtime_caches.timers.pty_pending_redraw = true;
                    self.set_display_link_running(true);
                }
                if !self.has_display_link() {
                    self.runtime_caches.timers.pty_pending_redraw = false;
                    self.runtime_caches.timers.pty_redraw_at =
                        Some(self.runtime_caches.timers.pty_redraw_at.map_or(next, |cur| cur.min(next)));
                }
                return;
            }
        }
        self.runtime_caches.timers.pty_redraw_at = None;
        self.runtime_caches.timers.pty_pending_redraw = false;
        self.request_redraw_with(perf::RedrawCause::Pty);
    }


    /// 绘制当前帧（委托 `crate::view::draw`）。
    pub fn redraw(&mut self) {
        self.refresh_minimized();
        if self.is_hidden() {
            self.blink.only_redraw = false;
            self.set_display_link_running(false);
            self.runtime_caches.timers.pty_redraw_at = None;
            if self.runtime_caches.timers.pty_pending_redraw {
                self.window_host.flags.dirty = true;
                self.runtime_caches.timers.pty_pending_redraw = false;
            } else if self.is_minimized() {
                self.window_host.flags.dirty = false;
            }
            return;
        }
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running
            && !self.window_host.flags.dirty
            && !self.runtime_caches.timers.pty_pending_redraw
            && !self.has_active_animation()
        {
            self.set_display_link_running(false);
            return;
        }
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running
            && !self.window_host.flags.dirty
            && self.runtime_caches.timers.pty_pending_redraw
            && !self.has_active_animation()
            && let Some(last) = self.runtime_caches.render_cache.window_cache.last_draw
            && should_defer_pty_vsync(
                Instant::now().saturating_duration_since(last),
                self.pty_frame_interval(),
            )
        {
            return;
        }
        let pty_tick = std::mem::take(&mut self.runtime_caches.timers.pty_pending_redraw);
        let frame_start = Instant::now();
        let t_redraw = self.runtime_caches.render_cache.perf.is_some().then_some(frame_start);
        if pty_tick
            && !self.window_host.flags.dirty
            && let Some(perf) = &mut self.runtime_caches.render_cache.perf
        {
            perf.record_request(false, perf::RedrawCause::Pty);
        }
        self.window_host.flags.dirty = false;
        self.runtime_caches.timers.pty_redraw_at = None;
        self.runtime_caches.render_cache.window_cache.last_draw = Some(frame_start);
        let Some(mut renderer) = self.window_host.renderer.take() else {
            return;
        };
        self.window_host.window_geometry.window_size = renderer.logical_size();
        let partial_blink = self.blink.only_redraw
            && !pty_tick
            && !self.has_active_animation()
            && !self.blink.rects.borrow().is_empty();
        if partial_blink {
            for &rect in self.blink.rects.borrow().iter() {
                renderer.damage_next_frame(rect);
            }
        } else {
            self.blink.only_redraw = false;
            self.blink.rects.borrow_mut().clear();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let (Some(window), Some(shadow)) = (
            self.window_host.window.as_deref(),
            self.window_host.platform_state.wayland_shadow.as_mut(),
        ) {
            let visible = !window.is_maximized() && window.fullscreen().is_none();
            shadow.sync(window, self.theme_state.palette.dark, visible);
        }
        let t_draw = t_redraw.map(|_| Instant::now());
        let _ = renderer.draw(|frame| {
            crate::view::draw(self, frame);
        });
        self.blink.only_redraw = false;
        let draw_us = t_draw.map_or(0, |t| t.elapsed().as_micros() as u64);
        self.window_host.renderer = Some(renderer);
        let ime_allowed = self.takes_ime();
        #[cfg(all(unix, not(target_os = "macos")))]
        let xim_handled = if let Some(window) = &self.window_host.window {
            let switched = self.ime.last_focus != Some(self.focus);
            self.ime.last_focus = Some(self.focus);
            let zoom = self.ui_zoom_factor();
            let area = ime_allowed.then_some(self.ime.cursor).flatten().map(|rect| {
                Rect::new(
                    rect.x * zoom,
                    rect.y * zoom,
                    rect.w.max(1.0) * zoom,
                    rect.h.max(1.0) * zoom,
                )
            });
            crate::x11::xim::sync(window, ime_allowed, area, switched)
        } else {
            false
        };
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let xim_handled = false;
        if !ime_allowed {
            self.ime.last_cursor = None;
            self.ime.preedit.clear();
            self.ime.field_preedit.clear();
            self.ime.preedit_cursor = None;
        }
        if xim_handled {
            self.ime.allowed = None;
            self.ime.last_cursor = None;
        } else {
            if self.ime.allowed != Some(ime_allowed) {
                self.ime.allowed = Some(ime_allowed);
                if let Some(window) = &self.window_host.window {
                    window.set_ime_allowed(ime_allowed);
                }
            }
            if ime_allowed && self.ime.cursor != self.ime.last_cursor {
                self.ime.last_cursor = self.ime.cursor;
                if let (Some(window), Some(rect)) = (&self.window_host.window, self.ime.cursor) {
                    let zoom = f64::from(self.ui_zoom_factor());
                    window.set_ime_cursor_area(
                        LogicalPosition::new(f64::from(rect.x) * zoom, f64::from(rect.y) * zoom),
                        LogicalSize::new(
                            f64::from(rect.w.max(1.0)) * zoom,
                            f64::from(rect.h.max(1.0)) * zoom,
                        ),
                    );
                }
            }
        }
        self.send_visible_credits();
        #[cfg(target_os = "macos")]
        self.publish_selection();
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running && !pty_tick && !self.has_active_animation() {
            self.set_display_link_running(false);
        }
        if let Some(start) = t_redraw {
            let redraw_us = start.elapsed().as_micros() as u64;
            let (panes, rows) = self.tabs_state.tabs.get(self.tabs_state.active).map_or((0, 0), |tab| {
                (tab.pane_count(), tab.panes().map(|p| p.grid_rows()).sum())
            });
            if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
                perf.record_frame(draw_us, redraw_us, panes, rows);
            }
        }
    }

    /// 返回下次需要唤醒的时刻（光标闪烁、光标沉降、拖选自动滚动、IPC 等待超时等）。
    pub fn next_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut due: Option<Instant> = None;
        let mut redraw = false;

        if !self.runtime_caches.request_state.ipc_waiters.is_empty() {
            // 原地移除超时项；没有超时时不分配也不重排整个队列。
            let mut i = 0;
            while i < self.runtime_caches.request_state.ipc_waiters.len() {
                let deadline = self.runtime_caches.request_state.ipc_waiters[i].deadline;
                if now >= deadline {
                    let waiter = self.runtime_caches.request_state.ipc_waiters.swap_remove(i);
                    let _ = waiter.reply.send(crate::ipc::json_error("wait_timeout"));
                } else {
                    due = Some(due.map_or(deadline, |d| d.min(deadline)));
                    i += 1;
                }
            }
        }

        if let Some((_, _, at)) = self.runtime_caches.pending_ssh_drops {
            if now >= at {
                self.flush_pending_ssh_drops();
                redraw = true;
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }
        if let Some(at) = self.runtime_caches.agent_panel_inval_due {
            if now >= at {
                self.runtime_caches.agent_panel_inval_due = None;
                self.invalidate_agent_panel_cache();
                self.runtime_caches.last_agent_panel_frame_inval = Some(now);
                let outcome = self.sync_agent_snapshots();
                if outcome.needs_redraw(
                    self.tabs_state.agent_panel.open || self.tabs_state.agent_panel.popover_anchor.is_some(),
                ) {
                    redraw = true;
                }
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }
        if let Some(at) = self.next_heuristic_wake() {
            if now >= at {
                self.invalidate_agent_panel_cache();
                let outcome = self.sync_agent_snapshots();
                if outcome.needs_redraw(
                    self.tabs_state.agent_panel.open || self.tabs_state.agent_panel.popover_anchor.is_some(),
                ) {
                    redraw = true;
                }
                if let Some(next_at) = self.next_heuristic_wake() {
                    due = Some(due.map_or(next_at, |d| d.min(next_at)));
                }
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }
        if !self.runtime_caches.approve_cooldowns.is_empty() {
            let before = self.runtime_caches.approve_cooldowns.len();
            self.runtime_caches.approve_cooldowns.retain(|_, &mut until| now < until);
            if self.runtime_caches.approve_cooldowns.len() != before {
                redraw = true;
            }
            if let Some(next_cd) = self.runtime_caches.approve_cooldowns.values().copied().min() {
                due = Some(due.map_or(next_cd, |d| d.min(next_cd)));
            }
        }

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
                    .tabs_state.header_state.toast
                    .until
                    .get_or_insert_with(|| now + Duration::from_secs(6));
                if hovered_toast {
                    let min_until = now + Duration::from_secs(2);
                    if *until < min_until {
                        *until = min_until;
                    }
                    let next = *until;
                    due = Some(due.map_or(next, |d| d.min(next)));
                } else if now >= *until {
                    self.dismiss_notice();
                    redraw = true;
                } else {
                    let next = *until;
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
        } else if self.tabs_state.header_state.toast.error.is_none() {
            self.tabs_state.header_state.toast.until = None;
            self.tabs_state.header_state.toast.action = None;
        }
        if self.runtime_caches.render_cache.scrollbars.expire_holds(now) {
            redraw = true;
        }
        if let Some(sb_wake) = self.runtime_caches.render_cache.scrollbars.next_hold_wake() {
            due = Some(due.map_or(sb_wake, |d| d.min(sb_wake)));
        }
        if let Some(up) = &self.transport_state.paste_state.upload_progress
            && !up.visible()
        {
            let show_at = up.started_at + paste::PROGRESS_SHOW_DELAY;
            if now >= show_at {
                redraw = true;
            } else {
                due = Some(due.map_or(show_at, |d| d.min(show_at)));
            }
        }

        if let Some(at) = self.runtime_caches.timers.frame_due {
            if now >= at {
                self.runtime_caches.timers.frame_due = None;
                self.note_window_frame();
                self.mark_state_dirty();
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        if let Some(at) = self.runtime_caches.timers.state_save_due {
            if now >= at {
                self.runtime_caches.timers.state_save_due = None;
                if !self.tabs_state.tabs.is_empty() {
                    self.save_state();
                }
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        if let Some(at) = self.runtime_caches.timers.config_save_due {
            if now >= at {
                self.runtime_caches.timers.config_save_due = None;
                // 权威配置由外壳在合并设置后统一原子落盘；窗口防抖计时器只做清理，
                // 不再用本窗口快照写 config.json（否则会覆盖其他窗口已合并的字段）。
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        if let Some(at) = self.poll_deferred_tab_spawns(now) {
            due = Some(due.map_or(at, |d| d.min(at)));
        }

        if let Some(at) = self.runtime_caches.timers.prefs_save_due {
            if now >= at {
                self.runtime_caches.timers.prefs_save_due = None;
                // 偏好/`hc` 与 Config 同属外壳权威快照；窗口本地不再整节写盘（见 prefs.rs）。
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        if matches!(self.pointer.drag, Drag::Select)
            && let Some(at) = self.runtime_caches.timers.auto_scroll_at
        {
            if now >= at {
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
                    let next = now + Duration::from_millis(40);
                    self.runtime_caches.timers.auto_scroll_at = Some(next);
                    due = Some(due.map_or(next, |d| d.min(next)));
                    redraw = true;
                } else {
                    self.runtime_caches.timers.auto_scroll_at = None;
                }
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        let animations = self.animations_enabled();
        let use_display_link = self.has_display_link();
        let mut run_display_link = self.runtime_caches.timers.pty_pending_redraw;
        let mut anim_running = false;

        if let Some((_, at)) = self.tabs_state.agent_panel.motion {
            if !animations || now.duration_since(at) >= agent_panel::SIDEBAR_ANIM {
                self.tabs_state.agent_panel.motion = None;
                self.sync_terminal_sizes();
                redraw = true;
            } else {
                anim_running = true;
            }
        }

        let expire_leaving = |at: Instant| !animations || now.duration_since(at) >= agent_panel::POPUP_OUT;
        if self.tabs_state.agent_panel.popover_leaving.is_some_and(|(_, _, at)| expire_leaving(at)) {
            self.tabs_state.agent_panel.popover_leaving = None;
            redraw = true;
        }
        if self.tabs_state.header_state.toast.leaving.as_ref().is_some_and(|(_, _, _, at)| expire_leaving(*at)) {
            self.tabs_state.header_state.toast.leaving = None;
            redraw = true;
        }
        if self.tabs_state.header_state.toolbar_leaving.is_some_and(|(_, at)| expire_leaving(at)) {
            self.tabs_state.header_state.toolbar_leaving = None;
            redraw = true;
        }
        if animations && (self.has_active_popup_animation() || self.has_visible_probe_spinner()) {
            anim_running = true;
        }
        if anim_running {
            if use_display_link {
                run_display_link = true;
            } else {
                let next = now + Duration::from_millis(16);
                due = Some(due.map_or(next, |d| d.min(next)));
                redraw = true;
            }
        }

        let hidden = self.is_hidden();

        if self.settings.open && self.settings.about_logo_at.is_some() {
            if !animations || self.settings.about_logo_build().is_none() {
                self.settings.about_logo_at = None;
                redraw = true;
            } else if self.window_host.flags.focused
                && !hidden
                && let Some(delay) = self.settings.about_logo_next_delay()
            {
                let next = self.runtime_caches.render_cache.window_cache.last_draw.map_or(now, |last| last + delay);
                if now >= next {
                    redraw = true;
                    let after = now + delay;
                    due = Some(due.map_or(after, |d| d.min(after)));
                } else {
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
        }

        if should_schedule_agent_anim_wake(
            animations,
            self.is_minimized(),
            self.runtime_caches.render_cache.window_cache.occluded,
            self.has_visible_animated_agent_status(),
        ) {
            let delay = agent_panel::agent_status_anim_interval(self.window_host.flags.focused);
            let next = self.runtime_caches.render_cache.window_cache.last_draw.map_or(now, |last| last + delay);
            if now >= next {
                redraw = true;
                let after = now + delay;
                due = Some(due.map_or(after, |d| d.min(after)));
            } else {
                due = Some(due.map_or(next, |d| d.min(next)));
            }
        }

        if matches!(self.pointer.drag, Drag::None) {
            if let Some(since) = self.tabs_state.header_state.hover_state.tooltip.since {
                let show_at = since + TOOLTIP_DELAY;
                if now < show_at {
                    due = Some(due.map_or(show_at, |d| d.min(show_at)));
                } else {
                    if !self.tabs_state.header_state.hover_state.tooltip.shown {
                        self.tabs_state.header_state.hover_state.tooltip.shown = true;
                        redraw = true;
                    }
                    if self.tooltip_opacity() < 1.0 {
                        if use_display_link {
                            run_display_link = true;
                        } else {
                            let next = now + Duration::from_millis(16);
                            due = Some(due.map_or(next, |d| d.min(next)));
                            redraw = true;
                        }
                    }
                }
            }
            if let Some((_, _, _, at)) = &self.tabs_state.header_state.hover_state.tooltip.leaving {
                if !animations || now.duration_since(*at) >= TOOLTIP_FADE {
                    self.tabs_state.header_state.hover_state.tooltip.leaving = None;
                    redraw = true;
                } else if use_display_link {
                    run_display_link = true;
                } else {
                    let next = now + Duration::from_millis(16);
                    due = Some(due.map_or(next, |d| d.min(next)));
                    redraw = true;
                }
            }
        }
        for (map, duration) in [
            (&mut self.tabs_state.pane_ui.external_writes, EXTERNAL_WRITE_FLASH),
            (&mut self.tabs_state.pane_ui.bell_flashes, BELL_FLASH),
        ] {
            let (r, dl, exp) =
                tick_flash_map(map, duration, now, animations, use_display_link);
            redraw |= r;
            run_display_link |= dl;
            if let Some(t) = exp {
                due = Some(due.map_or(t, |d| d.min(t)));
            }
        }

        if hidden {
            run_display_link = false;
        }
        if use_display_link {
            self.set_display_link_running(run_display_link);
            if run_display_link && !self.has_display_link() {
                let next = now + Duration::from_millis(16);
                due = Some(due.map_or(next, |d| d.min(next)));
                redraw = true;
            }
        }

        if let Some(find) = &self.tabs_state.search_state.find {
            let needs_tick = find.scan.is_some()
                || (find.stale && find.refreshed.is_none_or(|t| now >= t + FIND_REFRESH));
            if needs_tick {
                let (find_changed, more) = self.find_tick();
                if find_changed {
                    redraw = true;
                }
                if more {
                    let next = now + Duration::from_millis(1);
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
            if let Some(find) = &self.tabs_state.search_state.find
                && find.scan.is_none()
                && find.stale
            {
                let at = find.refreshed.map_or(now, |t| t + FIND_REFRESH);
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

        for tab in &mut self.tabs_state.tabs {
            if let Some(at) = tab.settle.map(|t| t + SETTLE) {
                if now >= at {
                    tab.settle = None;
                    redraw = true;
                } else {
                    due = Some(due.map_or(at, |d| d.min(at)));
                }
            }
        }

        let mut redraw_pty = false;
        if let Some(at) = self.runtime_caches.timers.pty_redraw_at {
            if now >= at {
                self.runtime_caches.timers.pty_redraw_at = None;
                redraw_pty = true;
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
            }
        }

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
        let mut blink_redraw = false;
        if needs_blink {
            if now >= self.blink.at {
                self.blink.visible = !self.blink.visible;
                self.blink.at = now + BLINK;
                blink_redraw = true;
            }
            due = Some(due.map_or(self.blink.at, |d| d.min(self.blink.at)));
        } else if !self.blink.visible {
            self.blink.visible = true;
            blink_redraw = true;
        }

        if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
            perf.maybe_report(now);
        }
        if redraw_pty {
            self.request_redraw_with(perf::RedrawCause::Pty);
        } else if redraw {
            self.request_redraw_with(perf::RedrawCause::Timer);
        } else if blink_redraw {
            self.request_blink_redraw();
        }
        due
    }
}

/// 清理过期高亮记录并计算下一帧刷新调度。
fn tick_flash_map(
    map: &mut std::collections::HashMap<u16, Instant>,
    duration: Duration,
    now: Instant,
    animations: bool,
    use_display_link: bool,
) -> (bool, bool, Option<Instant>) {
    if map.is_empty() {
        return (false, false, None);
    }
    let before = map.len();
    map.retain(|_, at| now.duration_since(*at) < duration);
    let mut redraw = map.len() != before;
    let mut run_display_link = false;
    let mut expire = None;
    if !map.is_empty() {
        if !animations {
            expire = map.values().map(|&at| at + duration).min();
        } else if use_display_link {
            run_display_link = true;
        } else {
            expire = Some(now + Duration::from_millis(16));
            redraw = true;
        }
    }
    (redraw, run_display_link, expire)
}

/// 纯 PTY 突发输出合并的最小帧间隔（60Hz / 16.667ms），避免 120Hz 高刷屏在连续刷屏时双倍 CPU 重绘。
const PTY_MIN_FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

/// 计算纯 PTY 突发输出合并的目标帧间隔（120Hz 夹紧至 ~16.667ms，60Hz/30Hz 保持原生刷新率）。
pub(crate) fn pty_frame_interval_for(native: Duration) -> Duration {
    native.max(PTY_MIN_FRAME_INTERVAL)
}

/// 判断当前 `VSync` 回调距上次绘制是否过近，应延后至下一 `VSync` 合并绘制纯 PTY 帧。
///
/// 预留 2ms `VSync` 抖动容差，确保 120Hz 屏幕按「隔一帧画一帧」稳定落在 ~60Hz。
#[cfg(any(target_os = "macos", test))]
pub(crate) fn should_defer_pty_vsync(elapsed: Duration, pty_interval: Duration) -> bool {
    elapsed < pty_interval.saturating_sub(Duration::from_millis(2))
}

/// 判断窗口当前是否需要安排 Agent 状态动画定时唤醒（最小化或完全遮挡时 0 FPS 停帧）。
pub(crate) const fn should_schedule_agent_anim_wake(
    animations: bool,
    minimized: bool,
    occluded: bool,
    has_animated: bool,
) -> bool {
    animations && !minimized && !occluded && has_animated
}

/// 判断窗口从完全遮挡恢复可见时是否需要按需补绘。
pub(crate) const fn should_redraw_on_unoccluded(
    was_occluded: bool,
    minimized: bool,
    has_pending_changes: bool,
    has_animation: bool,
) -> bool {
    was_occluded && !minimized && (has_pending_changes || has_animation)
}

#[cfg(test)]
mod tests {
    use super::{
        PTY_MIN_FRAME_INTERVAL, pty_frame_interval_for, should_defer_pty_vsync,
        should_redraw_on_unoccluded, should_schedule_agent_anim_wake,
    };
    use std::time::Duration;

    #[test]
    fn pty_frame_interval_caps_high_refresh_at_60hz_and_preserves_lower_rates() {
        let hz120 = Duration::from_nanos(1_000_000_000_000 / 120_000);
        let hz60 = Duration::from_micros(16_667);
        let hz30 = Duration::from_nanos(1_000_000_000_000 / 30_000);

        assert_eq!(pty_frame_interval_for(hz120), PTY_MIN_FRAME_INTERVAL);
        assert_eq!(pty_frame_interval_for(hz60), hz60);
        assert_eq!(pty_frame_interval_for(hz30), hz30);
    }

    #[test]
    fn pty_vsync_defer_skips_8ms_tick_and_draws_on_16ms_tick() {
        let pty_interval = pty_frame_interval_for(Duration::from_micros(8_333));
        assert!(should_defer_pty_vsync(Duration::from_micros(8_333), pty_interval));
        assert!(!should_defer_pty_vsync(Duration::from_millis(16), pty_interval));
        assert!(!should_defer_pty_vsync(Duration::from_micros(16_667), pty_interval));
    }

    #[test]
    fn occluded_window_skips_agent_anim_wake_and_restores_on_unocclude() {
        assert!(should_schedule_agent_anim_wake(true, false, false, true));
        assert!(!should_schedule_agent_anim_wake(true, false, true, true));
        assert!(!should_schedule_agent_anim_wake(true, true, false, true));
        assert!(!should_schedule_agent_anim_wake(false, false, false, true));
        assert!(!should_schedule_agent_anim_wake(true, false, false, false));

        assert!(should_redraw_on_unoccluded(true, false, true, false));
        assert!(should_redraw_on_unoccluded(true, false, false, true));
        assert!(!should_redraw_on_unoccluded(true, false, false, false));
        assert!(!should_redraw_on_unoccluded(true, true, true, true));
        assert!(!should_redraw_on_unoccluded(false, false, true, true));
    }
}
