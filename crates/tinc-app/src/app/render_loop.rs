//! 帧调度、VSync `DisplayLink`、界面重绘与定时唤醒循环。

use super::*;

/// 当前可见的转菊花/不确定进度条来源分类，供动画驱动判定与
/// 局部脏区判定共享同一套来源判断，避免两处条件漂移。
#[derive(Clone, Copy, Default)]
struct SpinnerTargets {
    /// 顶栏按钮上的转菊花（连接到… / 新建 Agent 探测）。
    header: bool,
    /// 右上角 Toast / 上传进度卡片上的不确定态进度条。
    toast: bool,
    /// 行内 Agent 快捷指令首次探测转菊花。
    inline: bool,
    /// 设置页忙碌/更新不确定进度条。
    settings: bool,
}

/// 当前绘制帧所属的局部 damage 作用域，用于区分主窗口与设置页的浮层阻塞规则。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PartialScope {
    MainWindow,
    SettingsOverlay,
    SettingsWindow,
}

impl TincApp {
    fn partial_scope(&self) -> PartialScope {
        if self.window_host.flags.is_settings_window {
            PartialScope::SettingsWindow
        } else if self.settings.open {
            PartialScope::SettingsOverlay
        } else {
            PartialScope::MainWindow
        }
    }
}

impl SpinnerTargets {
    fn any(self) -> bool {
        self.header || self.toast || self.inline || self.settings
    }

    /// 是否存在需要步进节拍的转菊花图标。
    fn spinner_icon(self) -> bool {
        self.header || self.inline
    }

    /// 是否存在连续扫过的不确定进度条。
    fn indeterminate_bar(self) -> bool {
        self.toast || self.settings
    }
}

impl TincApp {
    /// 收取 X11 XIM 产生的输入法事件（组字、提交与未被输入法消费的按键）并分发（对齐 Winc `poll_xim`）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn poll_xim(&mut self) {
        let Some(window) = self.window_host.window.clone() else {
            return;
        };
        for event in crate::x11::xim::take_events(&window) {
            match event {
                crate::x11::xim::XimEvent::Ime(ime) => self.on_ime(ime),
                crate::x11::xim::XimEvent::Key(key, modifiers) => {
                    // 未被输入法消费的按键按其按下时的修饰键处理：输入法答复时修饰键可能已经松开或按下。
                    let held = std::mem::replace(&mut self.pointer.input_state.modifiers, modifiers);
                    self.on_key(&key);
                    self.pointer.input_state.modifiers = held;
                }
            }
        }
    }

    /// 标记需要重绘并唤醒系统窗口。
    pub fn request_redraw(&mut self) {
        self.request_redraw_with(perf::RedrawCause::Other);
    }

    pub(super) fn request_redraw_with(&mut self, cause: perf::RedrawCause) {
        let invalidate_scroll_blit = !matches!(cause, perf::RedrawCause::Pty);
        self.request_redraw_inner(cause, false, invalidate_scroll_blit);
    }

    /// 终端视口纯滚动重绘请求（保留 `scroll_blit` 基线，供 `redraw()` 判定 `scroll_next_frame`）。
    pub(super) fn request_scroll_redraw(&mut self, cause: perf::RedrawCause) {
        self.runtime_caches.render_cache.scroll_blit.pending_scroll = true;
        self.request_redraw_inner(cause, false, false);
    }

    /// 设置正文滚动重绘：视图层仍整帧重建命中表（避免行命中坐标错位），
    /// 但只向渲染器提交一个单矩形光栅脏区（浮层为卡片+阴影，独立窗口为右侧正文）。
    pub(super) fn request_settings_scroll_redraw(&mut self) {
        let was_dirty = self.window_host.flags.dirty;
        // 仅当本帧此前已经由设置滚动独占裁切时，合并后续滚动仍可保留单矩形裁切；
        // 其他任何待绘请求都会先清除该覆盖并回退整帧。
        let had_scroll_override = self.runtime_caches.timers.raster_damage_override.is_some();
        self.request_redraw_with(perf::RedrawCause::Other);
        if (!was_dirty || had_scroll_override) && self.window_host.flags.dirty {
            self.runtime_caches.timers.raster_damage_override = self.settings_scroll_raster_rect();
        }
    }

    /// 通用高频滚动合帧入口：触控板/精密滚轮常以高于屏幕刷新率的频率上报事件，
    /// Wayland 后端交由合成器帧回调自然节流；其他平台距上一帧尚不足一个刷新周期时
    /// 推迟到下一帧边界统一重绘，空闲或已过帧间隔则立即出帧。
    pub(super) fn schedule_scroll_redraw(&mut self, kind: ScrollRedrawKind) {
        let now = Instant::now();
        let Some(due) = scroll_redraw_deadline_for(
            self.waits_for_wayland_callback(),
            self.runtime_caches.render_cache.window_cache.last_draw,
            now,
            self.frame_interval(),
        ) else {
            let merged = self
                .runtime_caches
                .timers
                .scroll_pending
                .take()
                .map_or(kind, |prev| prev.merge(kind));
            self.runtime_caches.timers.scroll_redraw_at = None;
            self.dispatch_scroll_redraw(merged);
            return;
        };
        let merged = self
            .runtime_caches
            .timers
            .scroll_pending
            .map_or(kind, |prev| prev.merge(kind));
        self.runtime_caches.timers.scroll_pending = Some(merged);
        self.runtime_caches.timers.scroll_redraw_at = Some(
            self.runtime_caches
                .timers
                .scroll_redraw_at
                .map_or(due, |cur| cur.min(due)),
        );
    }

    /// 按累计滚动类别分发到对应重绘路径（终端像素搬移 / 设置单矩形光栅 / 通用整帧）。
    fn dispatch_scroll_redraw(&mut self, kind: ScrollRedrawKind) {
        match kind {
            ScrollRedrawKind::Terminal => {
                self.request_scroll_redraw(perf::RedrawCause::Wheel);
            }
            ScrollRedrawKind::Settings => self.request_settings_scroll_redraw(),
            ScrollRedrawKind::Other => {
                self.request_redraw_with(perf::RedrawCause::Wheel);
            }
        }
    }

    fn request_redraw_inner(
        &mut self,
        cause: perf::RedrawCause,
        blink_only: bool,
        invalidate_scroll_blit: bool,
    ) {
        let Some(window) = &self.window_host.window else {
            return;
        };
        // 新请求默认清除滚动裁切覆盖；`request_settings_scroll_redraw` 会在本次请求后重新写入。
        self.runtime_caches.timers.raster_damage_override = None;
        let was_dirty = self.window_host.flags.dirty;
        let force_full = invalidate_scroll_blit
            || (blink_only && was_dirty)
            || (!blink_only
                && ((was_dirty && self.blink.only_redraw)
                    || self.runtime_caches.render_cache.scroll_blit.content_invalidated));
        if force_full {
            self.runtime_caches.render_cache.scroll_blit.invalidate_content();
            self.runtime_caches.timers.frame_damage.mark_full();
            self.runtime_caches.render_cache.visual_diff.clear_primed();
        }
        // `!invalidate_scroll_blit && !blink_only`（纯净 PTY 或终端纯滚动）保留 `FrameDamage::None`
        // 或已排入的 `Partial(_)` 脏区，使 `redraw()` 有机会走 `scroll_blit` / 合并路径；
        // 若回退则 `FrameDamage::None.resolve()` 仍安全退回整帧。
        self.runtime_caches.timers.retry_redraw_at = None;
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

    /// 按当前显示器刷新率刷新缓存帧间隔（低于 30Hz 或未检测到时按 60Hz，与 Winc 一致）。
    pub(crate) fn refresh_frame_interval(&mut self) {
        let mhz = self
            .window_host.window
            .as_ref()
            .and_then(|w| w.current_monitor())
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&v| v >= 30_000)
            .unwrap_or(60_000);
        self.runtime_caches.render_cache.window_cache.frame_interval =
            Duration::from_nanos(1_000_000_000_000 / u64::from(mhz));
        #[cfg(target_os = "macos")]
        if let (Some(link), Some(window)) = (
            self.window_host.platform_state.display_link.as_mut(),
            self.window_host.window.as_deref(),
        ) {
            link.update_refresh_rate(window);
        }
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
        #[cfg(target_os = "macos")]
        {
            if self.config.ui_animations == Some(false) {
                return false;
            }
            const REDUCE_MOTION_TTL: Duration = Duration::from_millis(500);
            let cache = &self.runtime_caches.reduce_motion_cache;
            let now = Instant::now();
            if let Some((at, reduce)) = cache.get()
                && now.saturating_duration_since(at) < REDUCE_MOTION_TTL
            {
                return !reduce;
            }
            let reduce = crate::macos::reduce_motion();
            cache.set(Some((now, reduce)));
            !reduce
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.config.ui_animations != Some(false)
        }
    }

    /// 是否由 Wayland 合成器的帧回调（`wl_surface::frame`）驱动滚动与连续过渡动画节拍。
    fn waits_for_wayland_callback(&self) -> bool {
        self.runtime_caches.render_cache.window_cache.wayland_frame_callback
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
        let minimized = self
            .window_host
            .window
            .as_ref()
            .is_some_and(|w| w.is_minimized() == Some(true));
        if self.runtime_caches.render_cache.window_cache.minimized == minimized {
            return;
        }
        self.runtime_caches.render_cache.window_cache.minimized = minimized;
        self.sync_renderer_visibility();
    }

    /// 把窗口的隐藏/前台状态同步到 `cpui-render` presenter（Apple 缓冲 purgeable、遮挡与恢复状态）。
    pub(crate) fn sync_renderer_visibility(&mut self) {
        let hidden = self.is_hidden();
        let foreground = self.window_host.flags.focused && !hidden;
        let cache = &mut self.runtime_caches.render_cache.window_cache;
        let occluded_changed = cache.renderer_occluded != hidden;
        let foreground_changed = cache.renderer_foreground != Some(foreground);
        if !occluded_changed && !foreground_changed {
            return;
        }
        if let Some(renderer) = self.window_host.renderer.as_mut() {
            if occluded_changed {
                renderer.set_occluded(hidden);
                cache.renderer_occluded = hidden;
            }
            if foreground_changed {
                renderer.set_foreground(foreground);
                cache.renderer_foreground = Some(foreground);
            }
        }
    }

    /// 返回已缓存的窗口最小化状态。
    pub(super) fn is_minimized(&self) -> bool {
        self.runtime_caches.render_cache.window_cache.minimized
    }

    /// 窗口是否完全不可见（最小化、被其他窗口完全遮挡或下拉终端已隐藏）。
    pub(crate) fn is_hidden(&self) -> bool {
        self.is_minimized()
            || self.runtime_caches.render_cache.window_cache.occluded
            || self.window_host.flags.quick_hidden
    }

    /// 标记下拉终端隐藏/重新可见，并同步渲染器生命周期与离屏缓存。
    #[cfg(target_os = "macos")]
    pub(crate) fn set_quick_hidden(&mut self, hidden: bool) {
        if self.window_host.flags.quick_hidden == hidden {
            return;
        }
        self.window_host.flags.quick_hidden = hidden;
        if hidden {
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
            self.set_display_link_running(false);
            self.release_offscreen_caches();
        }
        self.sync_renderer_visibility();
        if !hidden {
            // 隐藏期间可能已有未派发到系统窗口的 dirty 帧，先清掉再强制请求一次真实重绘。
            self.window_host.flags.dirty = false;
            self.request_redraw();
        }
    }

    /// 回收当前窗口的渲染离屏与排版临时缓存（窗口完全遮挡、最小化或下拉终端收起时调用）。
    pub(crate) fn release_offscreen_caches(&mut self) {
        self.settings.invalidate_backdrop();
        self.runtime_caches.render_cache.text_cache.borrow_mut().release();
        if self.window_host.flags.is_settings_window || self.settings.open {
            crate::view::clear_about_logo_caches();
        }
        if let Some(renderer) = self.window_host.renderer.as_mut() {
            renderer.make_idle_purgeable();
        }
    }

    /// 判断指定窗格当前是否正在展示行内 `?` Agent 快捷指令输入框。
    pub(super) fn pane_has_inline_agent(&self, pane_id: u16) -> bool {
        self.tabs_state
            .agent_panel
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.pane_id == pane_id)
    }

    /// 响应系统窗口遮挡状态变化：完全遮挡时立即停止 `DisplayLink`（0 FPS）并回收离屏缓存，重新可见时按需重绘。
    pub(crate) fn on_occluded(&mut self, occluded: bool) {
        let was_occluded = self.runtime_caches.render_cache.window_cache.occluded;
        self.runtime_caches.render_cache.window_cache.occluded = occluded;
        self.refresh_minimized();
        self.sync_renderer_visibility();
        let renderer_invalidated = self
            .window_host
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.is_invalidated());
        if occluded {
            self.set_display_link_running(false);
            self.release_offscreen_caches();
        } else if should_redraw_on_unoccluded(
            was_occluded,
            self.is_minimized(),
            self.window_host.flags.dirty
                || self.runtime_caches.timers.pty_pending_redraw
                || renderer_invalidated,
            self.has_any_active_animation()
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
    /// 供 [`Self::has_active_transition_animation`] 与 [`Self::next_wake`] 共用，避免帧调度与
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

    /// 分类当前可见的转菊花/不确定态进度条来源（仅窗口可见且确实展示时返回）。
    fn spinner_targets(&self) -> SpinnerTargets {
        if self.is_hidden() {
            return SpinnerTargets::default();
        }
        let settings_visible = self.window_host.flags.is_settings_window || self.settings.open;
        let searching = self.settings.searching();
        #[cfg(target_os = "macos")]
        let shell_cmd_busy = self.settings.shell_command_busy;
        #[cfg(not(target_os = "macos"))]
        let shell_cmd_busy = false;
        let integration_busy = shell_cmd_busy || self.settings.agent_skill_busy;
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
        let settings_only = settings_visible;
        let header = !settings_only
            && (matches!(
                self.runtime_caches.probes.pending_connect_menu,
                Some(super::ui_state::PendingConnectPopup::Header(_))
            ) || (self.runtime_caches.probes.agents_probe_started_at.is_some()
                && self.runtime_caches.probes.pending_new_agent_tab_menu.is_some()));
        let inline_detecting = !settings_only
            && self.runtime_caches.probes.agents_probe_started_at.is_some()
            && self
                .tabs_state
                .agent_panel
                .inline_agent
                .active
                .as_ref()
                .is_some_and(|p| p.target_agent.is_none());
        let toast = !settings_only && (toast_indeterminate || indeterminate_upload);
        let settings = settings_visible
            && ((integration_busy
                && (self.settings.page == settings::Page::Integration || searching))
                || (about_indeterminate
                    && (self.settings.page == settings::Page::About || searching)));
        SpinnerTargets {
            header,
            toast,
            inline: inline_detecting,
            settings,
        }
    }

    /// 除「滚动条淡入/淡出/加宽」以外，是否还有其他过渡动画在播放。
    fn has_other_transition_animation(&self) -> bool {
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
            || self.settings.has_active_animation()
        {
            return true;
        }
        self.tabs_state.pane_ui.external_writes
            .values()
            .any(|at| at.elapsed() < EXTERNAL_WRITE_FLASH)
            || self
                .tabs_state.pane_ui.bell_flashes
                .values()
                .any(|at| at.elapsed() < BELL_FLASH)
    }

    /// 当前是否有需要按原生刷新节奏推进的过渡动画（用于决定是否保持 `DisplayLink` 运行）。
    fn has_active_transition_animation(&self) -> bool {
        if !self.animations_enabled() {
            return false;
        }
        self.has_other_transition_animation()
            || self.runtime_caches.render_cache.scrollbars.has_active_animation()
    }

    /// 当前是否有可见的转菊花/不确定态进度条动画（单独按约 30fps 驱动，不占 `DisplayLink`）。
    fn has_active_spinner_animation(&self) -> bool {
        self.animations_enabled() && self.spinner_targets().any()
    }

    /// 是否任意动画（过渡类或转菊花类）仍在进行。
    fn has_any_active_animation(&self) -> bool {
        self.has_active_transition_animation() || self.has_active_spinner_animation()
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

    /// 当前是否正在绘制局部脏区帧（供视图层区域守门与命中表复用判定）。
    pub(crate) fn is_partial_frame(&self) -> bool {
        self.runtime_caches.render_cache.partial_frame
    }

    /// 清理已完成的浮层/提示退场状态，返回是否有状态被清理（供 `prepare_frame` 与 `next_wake` 共用）。
    fn expire_finished_leaving(&mut self, now: Instant) -> bool {
        let animations = self.animations_enabled();
        let expire_leaving = |at: Instant| !animations || now.duration_since(at) >= agent_panel::POPUP_OUT;
        let mut changed = false;
        if self.tabs_state.agent_panel.popover_leaving.is_some_and(|(_, _, at)| expire_leaving(at)) {
            self.tabs_state.agent_panel.popover_leaving = None;
            changed = true;
        }
        if self.tabs_state.header_state.toast.leaving.as_ref().is_some_and(|(_, _, _, at)| expire_leaving(*at)) {
            self.tabs_state.header_state.toast.leaving = None;
            changed = true;
        }
        if self.tabs_state.header_state.toolbar_leaving.is_some_and(|(_, at)| expire_leaving(at)) {
            self.tabs_state.header_state.toolbar_leaving = None;
            changed = true;
        }
        changed
    }

    /// 帧前状态推进：统一收口设置动画收尾与退场状态过期。
    fn prepare_frame(&mut self, now: Instant) {
        let _ = self.settings.settle_animations();
        let _ = self.expire_finished_leaving(now);
    }

    /// 按刷新率合并高频 PTY 输出重绘；空闲首帧立即绘制以保持输入零延迟。
    ///
    /// `clean_pty` 为真表示本轮仅收到单个可见窗格的纯净局部 `FromHelper::Frame`，
    /// 保留 `scroll_blit` 增量规划资格；为假时强制升级整帧。
    pub(super) fn schedule_pty_redraw(&mut self, clean_pty: bool) {
        let now = Instant::now();
        // 任何 PTY 更新都可能改变设置浮层下方的背景快照，必须取消纯滚动单矩形裁切。
        self.runtime_caches.timers.raster_damage_override = None;
        if !clean_pty {
            self.runtime_caches.render_cache.scroll_blit.invalidate_content();
        }
        if self.window_host.flags.dirty {
            if matches!(
                self.runtime_caches.timers.frame_damage,
                frame_damage::FrameDamage::Partial(_)
            ) {
                if !clean_pty {
                    // 非纯净 PTY 更新叠加外部局部脏区时直接升级整帧，避免丢掉任一方脏区。
                    self.runtime_caches.timers.frame_damage.mark_full();
                    self.runtime_caches.render_cache.visual_diff.clear_primed();
                    self.runtime_caches.render_cache.scroll_blit.invalidate_content();
                }
            } else if !clean_pty {
                self.runtime_caches.timers.frame_damage.mark_full();
                self.runtime_caches.render_cache.visual_diff.clear_primed();
            }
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


    /// 为不透明主窗口声明本帧由 renderer 背景填充 pass 一并绘制的窗格底色；透明模式或设置窗口清空。
    fn prepare_pane_base_layer(&mut self, renderer: &mut Renderer) {
        let mut base = std::mem::take(&mut self.runtime_caches.render_cache.scratch.base_surfaces);
        base.clear();
        if !renderer.is_transparent()
            && !self.window_host.flags.is_settings_window
            && self.tabs_state.tabs.get(self.tabs_state.active).is_some()
        {
            let pane_bg = self.pane_surface_bg(self.theme_state.terminal_palette.editor_bg);
            if pane_bg.a >= 1.0 {
                let (rects, _) = self.active_pane_layout();
                base.extend(rects.into_iter().flatten().map(|rect| (rect, pane_bg)));
            }
        }
        renderer.base_next_frame(&base);
        self.runtime_caches.render_cache.scratch.base_surfaces = base;
    }

    /// 绘制当前帧（委托 `crate::view::draw`）。
    pub fn redraw(&mut self) {
        self.refresh_minimized();
        self.sync_renderer_visibility();
        // 任何提前返回（隐藏/DisplayLink 停摆/PTY 推迟）都应丢弃过期局部脏区，避免泄漏到下一真正绘制的帧。
        let mut pending_damage = std::mem::take(&mut self.runtime_caches.timers.frame_damage);
        let raster_damage_override = self.runtime_caches.timers.raster_damage_override.take();
        self.runtime_caches.timers.retry_redraw_at = None;
        if self.is_hidden() {
            self.blink.only_redraw = false;
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
            self.runtime_caches.render_cache.prev_frame_had_settings_outer_overlay = true;
            self.set_display_link_running(false);
            self.runtime_caches.timers.pty_redraw_at = None;
            self.runtime_caches.timers.scroll_redraw_at = None;
            self.runtime_caches.timers.scroll_pending = None;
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
            && !self.has_active_transition_animation()
        {
            self.set_display_link_running(false);
            return;
        }
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running
            && !self.window_host.flags.dirty
            && self.runtime_caches.timers.pty_pending_redraw
            && !self.has_active_transition_animation()
            && let Some(last) = self.runtime_caches.render_cache.window_cache.last_draw
            && should_defer_pty_vsync(
                Instant::now().saturating_duration_since(last),
                self.pty_frame_interval(),
            )
        {
            return;
        }
        #[cfg(target_os = "macos")]
        let display_link_animation_tick = self.window_host.platform_state.display_link_running
            && !self.window_host.flags.dirty
            && !self.runtime_caches.timers.pty_pending_redraw;
        #[cfg(not(target_os = "macos"))]
        let display_link_animation_tick = false;
        let pty_tick = std::mem::take(&mut self.runtime_caches.timers.pty_pending_redraw);
        let frame_start = Instant::now();
        self.prepare_frame(frame_start);
        if self.has_active_spinner_animation() {
            self.runtime_caches.timers.last_spinner_step =
                Some(self.runtime_caches.render_cache.activity.spinner_step(frame_start));
        } else {
            self.runtime_caches.timers.last_spinner_step = None;
        }
        let t_redraw = self.runtime_caches.render_cache.perf.is_some().then_some(frame_start);
        if pty_tick
            && !self.window_host.flags.dirty
            && let Some(perf) = &mut self.runtime_caches.render_cache.perf
        {
            perf.record_request(false, perf::RedrawCause::Pty);
        }
        self.window_host.flags.dirty = false;
        self.runtime_caches.timers.pty_redraw_at = None;
        let Some(mut renderer) = self.window_host.renderer.take() else {
            return;
        };
        let scale = renderer.scale();
        let win_size = renderer.logical_size();
        self.window_host.window_geometry.window_size = win_size;
        let window_rect = Rect::new(0.0, 0.0, win_size.0, win_size.1);
        let renderer_invalidated = renderer.is_invalidated();
        if renderer_invalidated {
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
        }
        let partial_blink = self.blink.only_redraw
            && !pty_tick
            && !renderer_invalidated
            && !self.has_any_active_animation()
            && !self.has_blocking_overlay_for_partial_damage()
            && !self.blink.rects.borrow().is_empty();
        let other_anim = self.has_other_transition_animation();
        let scrollbar_anim = self.animations_enabled()
            && self.runtime_caches.render_cache.scrollbars.has_active_animation();
        let spinner_anim = self.has_active_spinner_animation();
        let has_pending_pty = !matches!(
            self.runtime_caches.render_cache.scroll_blit.pending_pty,
            scroll_blit::PendingPtyDamage::None
        );
        let has_pending_scroll = std::mem::take(
            &mut self.runtime_caches.render_cache.scroll_blit.pending_scroll,
        );
        let has_terminal_delta = pty_tick || has_pending_pty || has_pending_scroll;
        let can_try_scroll_blit = !renderer_invalidated
            && !partial_blink
            && !other_anim
            && !spinner_anim
            && !matches!(pending_damage, frame_damage::FrameDamage::Full)
            && has_terminal_delta
            && self.runtime_caches.render_cache.scroll_blit.valid
            && !self.runtime_caches.render_cache.scroll_blit.content_invalidated;
        let scroll_blit_plan = if can_try_scroll_blit
            && let Some(snaps) = self.collect_pane_snapshots(scale)
        {
            self.plan_scroll_or_pty_blit(scale, window_rect, &snaps)
        } else {
            scroll_blit::ScrollBlitPlan::Fallback
        };
        let mut scroll_blit_cursor_sync: Option<(Option<Rect>, Option<Rect>)> = None;
        let merged_blit = match scroll_blit_plan {
            scroll_blit::ScrollBlitPlan::Partial {
                scroll,
                damage,
                active_cursor,
                active_ime_cursor,
            } => {
                let final_damage = match &pending_damage {
                    frame_damage::FrameDamage::None => Some(damage),
                    frame_damage::FrameDamage::Partial(extra) => {
                        merge_scroll_blit_with_pending_damage(
                            scroll.map(|(area, _)| area),
                            &damage,
                            extra,
                            window_rect,
                        )
                    }
                    frame_damage::FrameDamage::Full => None,
                };
                final_damage.map(|merged| (scroll, merged, active_cursor, active_ime_cursor))
            }
            scroll_blit::ScrollBlitPlan::Fallback => None,
        };
        let mut damage_metrics = (0usize, 1.0_f32);
        let mut submitted_partial_outside_body = false;
        let is_partial = if let Some((scroll, merged, active_cursor, active_ime_cursor)) =
            merged_blit
        {
            self.blink.only_redraw = false;
            self.blink.rects.borrow_mut().clear();
            if let Some((area, dy)) = scroll {
                renderer.scroll_next_frame(area, 0.0, dy);
            }
            for rect in merged.iter() {
                renderer.damage_next_frame(*rect);
            }
            damage_metrics = (
                merged.len(),
                damage_ink::damage_area_ratio(merged.as_slice(), window_rect),
            );
            scroll_blit_cursor_sync = Some((active_cursor, active_ime_cursor));
            true
        } else {
            let mut resolved_damage = if renderer_invalidated {
                pending_damage.mark_full();
                self.blink.only_redraw = false;
                self.blink.rects.borrow_mut().clear();
                frame_damage::ResolvedDamage::Full
            } else if partial_blink {
                let mut d = frame_damage::FrameDamage::None;
                for &rect in self.blink.rects.borrow().iter() {
                    d.add_rect(rect);
                }
                d.resolve(window_rect)
            } else {
                self.blink.only_redraw = false;
                if has_terminal_delta {
                    pending_damage.mark_full();
                } else if pending_damage.is_none()
                    && display_link_animation_tick
                    && !other_anim
                    && scrollbar_anim
                    && !self.has_blocking_overlay_for_partial_damage()
                    && let Some(rects) = self
                        .runtime_caches
                        .render_cache
                        .scrollbars
                        .active_animation_damage_rects()
                {
                    for &rect in rects.iter() {
                        pending_damage.add_rect(rect);
                    }
                    if spinner_anim && !self.collect_spinner_damage(&mut pending_damage) {
                        pending_damage.mark_full();
                    }
                }
                pending_damage.resolve(window_rect)
            };
            if self.partial_scope() == PartialScope::SettingsOverlay
                && let frame_damage::ResolvedDamage::Partial(rects) = &resolved_damage
                && rects.iter().any(|rect| !self.settings_overlay_rect_allowed(*rect))
            {
                resolved_damage = frame_damage::ResolvedDamage::Full;
            }
            match resolved_damage {
                frame_damage::ResolvedDamage::Partial(rects) => {
                    let body = self.body_rect();
                    submitted_partial_outside_body = rects.iter().all(|r| {
                        let hit = r.intersect(body);
                        hit.w <= 0.0 || hit.h <= 0.0
                    });
                    for rect in rects.iter() {
                        renderer.damage_next_frame(*rect);
                    }
                    damage_metrics = (
                        rects.len(),
                        damage_ink::damage_area_ratio(rects.as_slice(), window_rect),
                    );
                    true
                }
                frame_damage::ResolvedDamage::Full => {
                    self.blink.rects.borrow_mut().clear();
                    // 设置滚动与设置浮层普通交互：视图层按整帧重建命中表，仅让渲染器刷新单矩形区域。
                    let raster_rect = raster_damage_override
                        .or_else(|| self.settings_card_only_damage_rect(scale));
                    if !renderer_invalidated
                        && !has_terminal_delta
                        && let Some(rect) = raster_rect
                    {
                        let rect = rect.intersect(window_rect);
                        if rect.w > 0.0 && rect.h > 0.0 {
                            renderer.damage_next_frame(rect);
                            damage_metrics =
                                (1, damage_ink::damage_area_ratio(&[rect], window_rect));
                        }
                    }
                    false
                }
            }
        };
        // 本帧若已以完整视图重建（不论 damage 是否为单矩形裁切），当前滚动状态已经全部进入画面，
        // 取消尚未触发的合帧定时器，避免紧接一帧重复重绘。
        if !is_partial {
            self.runtime_caches.timers.scroll_redraw_at = None;
            self.runtime_caches.timers.scroll_pending = None;
        }
        // 设置浮层复用背景快照时仅做光栅层卡片裁剪，仍允许视图层更新输入法光标、滚动条与设置页命中表。
        // 设置页视图已按 `is_partial_frame()` 自带守门与命中表保留，与主窗口共用同一局部帧标记。
        let view_partial = is_partial;
        #[cfg(all(unix, not(target_os = "macos")))]
        if let (Some(window), Some(shadow)) = (
            self.window_host.window.as_deref(),
            self.window_host.platform_state.wayland_shadow.as_mut(),
        ) {
            let visible = !window.is_maximized() && window.fullscreen().is_none();
            shadow.sync(window, self.theme_state.palette.dark, visible);
        }
        let prev_toast_rect = self.runtime_caches.render_cache.toast_damage_rect;
        let pty_full_draw = pty_tick || has_pending_pty;
        self.prepare_pane_base_layer(&mut renderer);
        self.runtime_caches.render_cache.partial_frame = view_partial;
        let t_draw = t_redraw.map(|_| Instant::now());
        let drawn = renderer.draw(|frame| {
            crate::view::draw(self, frame);
        });
        let draw_us = t_draw.map_or(0, |t| t.elapsed().as_micros() as u64);
        self.runtime_caches.render_cache.partial_frame = false;
        let reclaimed = renderer.take_reclaimed();
        if reclaimed > 0 {
            renderer.invalidate();
        }
        self.window_host.renderer = Some(renderer);
        if reclaimed > 0 {
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
            self.runtime_caches.render_cache.prev_frame_had_settings_outer_overlay = true;
            self.window_host.flags.dirty = true;
            self.request_redraw();
        }
        if !drawn {
            // 呈现缓冲正忙，保留 dirty 并升级为整帧在下一刷新周期重试，避免事件帧丢失。
            self.blink.only_redraw = false;
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
            self.window_host.flags.dirty = true;
            if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
                perf.record_skipped();
            }
            if self.has_display_link() {
                self.set_display_link_running(true);
            }
            self.runtime_caches.timers.retry_redraw_at = Some(frame_start + self.frame_interval());
            return;
        }
        if reclaimed == 0 {
            self.runtime_caches.render_cache.prev_frame_had_settings_outer_overlay =
                self.settings.open
                    && (self.settings_outer_overlay_active()
                        || (!self.window_host.flags.is_settings_window
                            && !crate::view::settings_backdrop_covers(self, window_rect, scale)));
        }
        let visual_diff_primed = self.runtime_caches.render_cache.visual_diff.take_primed();
        if !is_partial {
            if pty_full_draw || renderer_invalidated {
                self.runtime_caches.render_cache.visual_diff.invalidate();
            } else if !visual_diff_primed {
                self.prime_visual_diff_after_full_frame();
            }
        }
        // 局部帧中若 Toast 文案变化导致尺寸改变，补一帧整帧同步重建 `header_hits` 与边缘像素。
        if view_partial
            && reclaimed == 0
            && self.runtime_caches.render_cache.toast_damage_rect != prev_toast_rect
        {
            self.request_redraw();
        }
        if let Some((active_cursor, active_ime_cursor)) = scroll_blit_cursor_sync {
            let mut blink_rects = self.blink.rects.borrow_mut();
            blink_rects.clear();
            if let Some(cursor) = active_cursor {
                blink_rects.push(cursor.inset(-1.0, -1.0));
            }
            drop(blink_rects);
            self.ime.cursor = active_ime_cursor;
        }
        if reclaimed == 0 {
            let sb = &self.runtime_caches.render_cache.scroll_blit;
            let reuse_scroll_baseline = is_partial
                && submitted_partial_outside_body
                && !has_terminal_delta
                && !sb.content_invalidated
                && sb.valid
                && (sb.scale - scale).abs() <= 1e-4
                && sb.active_tab == self.tabs_state.active
                && sb.window_size == win_size
                && sb.last_blink_visible == self.blink.visible
                && prev_toast_rect == self.runtime_caches.render_cache.toast_damage_rect
                && !scrollbar_anim
                && !self.runtime_caches.render_cache.scrollbars.has_active_animation();
            if !reuse_scroll_baseline {
                let post_snapshots = self.collect_pane_snapshots(scale);
                let sb = &mut self.runtime_caches.render_cache.scroll_blit;
                sb.scale = scale;
                sb.active_tab = self.tabs_state.active;
                sb.window_size = win_size;
                sb.content_invalidated = false;
                sb.pending_pty = scroll_blit::PendingPtyDamage::None;
                sb.last_blink_visible = self.blink.visible;
                if let Some(panes) = post_snapshots {
                    sb.valid = true;
                    sb.panes = panes;
                } else {
                    sb.valid = false;
                    sb.panes.clear();
                }
            }
        }
        self.runtime_caches.render_cache.window_cache.last_draw = Some(frame_start);
        self.blink.only_redraw = false;
        let ime_allowed = self.takes_ime();
        #[cfg(all(unix, not(target_os = "macos")))]
        if self.window_host.platform_state.xim_proxy.is_none() {
            let wake = Arc::clone(&self.window_host.wake);
            self.window_host.platform_state.xim_proxy =
                Some(crate::winc::WindowProxy::new(move |_| wake()));
        }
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
            let xim_proxy = self.window_host.platform_state.xim_proxy.as_ref();
            crate::x11::xim::sync(window, xim_proxy, ime_allowed, area, switched)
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
            self.ime.terminal_cell = None;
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
            if self.window_host.flags.focused
                && ime_allowed
                && self.ime.cursor != self.ime.last_cursor
            {
                self.ime.last_cursor = self.ime.cursor;
                if let (Some(window), Some(rect)) = (&self.window_host.window, self.ime.cursor) {
                    let zoom = f64::from(self.ui_zoom_factor());
                    let position =
                        LogicalPosition::new(f64::from(rect.x) * zoom, f64::from(rect.y) * zoom);
                    let size = LogicalSize::new(
                        f64::from(rect.w.max(1.0)) * zoom,
                        f64::from(rect.h.max(1.0)) * zoom,
                    );
                    #[cfg(target_os = "macos")]
                    let deferred = self
                        .window_host
                        .platform_state
                        .text_input
                        .as_ref()
                        .is_some_and(|ctx| {
                            ctx.defer_initial_area(
                                position,
                                size,
                                self.focus == Focus::Terminal
                                    && self.ime.preedit.is_empty()
                                    && self.ime.field_preedit.is_empty(),
                            )
                        });
                    #[cfg(not(target_os = "macos"))]
                    let deferred = false;
                    if !deferred {
                        window.set_ime_cursor_area(position, size);
                    }
                }
            }
        }
        self.send_visible_credits();
        #[cfg(target_os = "macos")]
        self.publish_selection();
        if self.waits_for_wayland_callback()
            && !self.is_hidden()
            && !self.window_host.flags.dirty
            && self.has_active_transition_animation()
        {
            self.request_redraw();
        }
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running
            && !pty_tick
            && !self.has_active_transition_animation()
        {
            self.set_display_link_running(false);
        }
        if let Some(start) = t_redraw {
            let redraw_us = start.elapsed().as_micros() as u64;
            let frame_interval = self.frame_interval();
            let (panes, rows) = self.tabs_state.tabs.get(self.tabs_state.active).map_or((0, 0), |tab| {
                (tab.pane_count(), tab.panes().map(|p| p.grid_rows()).sum())
            });
            if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
                perf.record_damage(damage_metrics.0, damage_metrics.1);
                perf.record_frame(draw_us, redraw_us, frame_interval, is_partial, panes, rows);
            }
        }
    }

    /// 返回下次需要唤醒的时刻（光标闪烁、光标沉降、拖选自动滚动、IPC 等待超时等）。
    pub fn next_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut due: Option<Instant> = None;
        let mut redraw = false;

        if let Some(renderer) = self.window_host.renderer.as_mut() {
            let mut next = renderer.purgeable_at();
            if next.is_some_and(|time| now >= time) {
                renderer.make_idle_purgeable();
                next = renderer.purgeable_at();
            }
            if let Some(time) = next {
                due = Some(due.map_or(time, |d| d.min(time)));
            }
        }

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

        if let Some(at) = self
            .runtime_caches
            .pending_ssh_drops
            .as_ref()
            .map(|batch| batch.due)
        {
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
                    self.try_queue_visual_diff();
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
        if self.tabs_state.agent_panel.pending_discovered_agent.is_some()
            && self.try_show_pending_discovered_agent()
        {
            redraw = true;
        }
        let animations = self.animations_enabled();
        let scrollbar_hold_expired = self
            .runtime_caches
            .render_cache
            .scrollbars
            .expire_holds(now, animations);
        if let Some(sb_wake) = self.runtime_caches.render_cache.scrollbars.next_hold_wake() {
            due = Some(due.map_or(sb_wake, |d| d.min(sb_wake)));
        }
        if let Some(up) = &self.transport_state.paste_state.upload_progress {
            if !up.visible() {
                let show_at = up.started_at + paste::PROGRESS_SHOW_DELAY;
                if now >= show_at {
                    redraw = true;
                } else {
                    due = Some(due.map_or(show_at, |d| d.min(show_at)));
                }
            } else if self.runtime_caches.render_cache.toast_damage_rect.is_none()
                && !self.tabs_state.tabs.is_empty()
            {
                // 延迟显现期刚过且尚未绘制过上传卡片（含关闭动效模式），确保首次立即显示。
                redraw = true;
            }
        }

        if let Some(at) = self.runtime_caches.timers.retry_redraw_at {
            if now >= at {
                self.runtime_caches.timers.retry_redraw_at = None;
                if self.window_host.flags.dirty {
                    if !self.is_hidden()
                        && let Some(window) = &self.window_host.window
                    {
                        window.request_redraw();
                    }
                } else {
                    redraw = true;
                }
            } else {
                due = Some(due.map_or(at, |d| d.min(at)));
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

        if let Some(at) = self.tab_number_hints_tick(now) {
            due = Some(due.map_or(at, |d| d.min(at)));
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

        if let Some(at) = self.hold_terminal_preedit(now) {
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

        let animation_interval = self.frame_interval();
        if self.settings.settle_animations() {
            redraw = true;
        }
        let use_display_link = self.has_display_link();
        let use_wayland_callback = !use_display_link && self.waits_for_wayland_callback();
        let mut run_display_link = self.runtime_caches.timers.pty_pending_redraw;
        let mut request_wayland_frame = false;
        let mut anim_running = false;
        let mut scrollbar_only_redraw = false;
        let mut spinner_only_redraw = false;
        let mut agent_status_only_redraw = false;
        let mut about_logo_damage: Option<Rect> = None;

        if let Some((_, at)) = self.tabs_state.agent_panel.motion {
            if !animations || now.duration_since(at) >= agent_panel::SIDEBAR_ANIM {
                self.tabs_state.agent_panel.motion = None;
                self.sync_terminal_sizes();
                redraw = true;
            } else {
                anim_running = true;
            }
        }

        if self.expire_finished_leaving(now) {
            redraw = true;
        }
        let scrollbar_animating = animations
            && self.runtime_caches.render_cache.scrollbars.has_active_animation();
        if animations && (self.has_active_popup_animation() || self.settings.has_active_animation()) {
            anim_running = true;
        }
        if scrollbar_animating || scrollbar_hold_expired {
            if scrollbar_animating && use_display_link {
                run_display_link = true;
            } else if scrollbar_animating && use_wayland_callback {
                request_wayland_frame = true;
            } else {
                scrollbar_only_redraw = true;
                if scrollbar_animating {
                    let next = now + animation_interval;
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
        }
        if anim_running {
            if use_display_link {
                run_display_link = true;
            } else if use_wayland_callback {
                request_wayland_frame = true;
            } else {
                let next = now + animation_interval;
                due = Some(due.map_or(next, |d| d.min(next)));
                redraw = true;
            }
        }
        // 转菊花采用 CPUI 步进节拍（8 步/圈、每步 125ms），只在步进边界重绘；
        // 不确定进度条保持连续扫过（约 30fps）。若已有过渡动画/DisplayLink 帧在刷新则不叠加独立定时。
        if self.has_active_spinner_animation()
            && !self.has_active_transition_animation()
            && !run_display_link
            && !request_wayland_frame
            && self.runtime_caches.timers.pty_redraw_at.is_none()
        {
            let targets = self.spinner_targets();
            let activity = &self.runtime_caches.render_cache.activity;
            if targets.spinner_icon() {
                let step = activity.spinner_step(now);
                if self.runtime_caches.timers.last_spinner_step != Some(step) {
                    spinner_only_redraw = true;
                    self.runtime_caches.timers.last_spinner_step = Some(step);
                }
                let next = activity.next_spinner_turn(now);
                due = Some(due.map_or(next, |d| d.min(next)));
            }
            if targets.indeterminate_bar() {
                let delay = animation_interval.max(SPINNER_FRAME_INTERVAL);
                let next = self
                    .runtime_caches
                    .render_cache
                    .window_cache
                    .last_draw
                    .map_or(now, |last| last + delay);
                if now >= next {
                    spinner_only_redraw = true;
                    let after = now + delay;
                    due = Some(due.map_or(after, |d| d.min(after)));
                } else {
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
        }

        let hidden = self.is_hidden();

        if self.settings.open && self.settings.about_logo_at.is_some() {
            if !animations || self.settings.about_logo_build().is_none() {
                self.settings.about_logo_at = None;
                redraw = true;
            } else if self.window_host.flags.focused
                && !hidden
                && let Some(logo_rect) = crate::view::about_logo_rect(self)
                && let Some(delay) = self.settings.about_logo_next_delay()
            {
                let next = self.runtime_caches.render_cache.window_cache.last_draw.map_or(now, |last| last + delay);
                if now >= next {
                    about_logo_damage = Some(logo_rect);
                    let after = now + delay;
                    due = Some(due.map_or(after, |d| d.min(after)));
                } else {
                    due = Some(due.map_or(next, |d| d.min(next)));
                }
            }
        }

        if should_schedule_agent_anim_wake(
            animations,
            self.window_host.flags.focused,
            self.is_minimized(),
            self.runtime_caches.render_cache.window_cache.occluded,
            self.has_visible_animated_agent_status(),
        ) {
            let delay = agent_panel::agent_status_anim_interval(self.window_host.flags.focused);
            let next = self.runtime_caches.render_cache.window_cache.last_draw.map_or(now, |last| last + delay);
            if now >= next {
                agent_status_only_redraw = true;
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
                        } else if use_wayland_callback {
                            request_wayland_frame = true;
                        } else {
                            let next = now + animation_interval;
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
                } else if use_wayland_callback {
                    request_wayland_frame = true;
                } else {
                    let next = now + animation_interval;
                    due = Some(due.map_or(next, |d| d.min(next)));
                    redraw = true;
                }
            }
        }
        for (map, duration) in [
            (&mut self.tabs_state.pane_ui.external_writes, EXTERNAL_WRITE_FLASH),
            (&mut self.tabs_state.pane_ui.bell_flashes, BELL_FLASH),
        ] {
            let (r, follows_refresh, exp) = tick_flash_map(
                map,
                duration,
                now,
                animation_interval,
                animations,
                use_display_link || use_wayland_callback,
            );
            redraw |= r;
            if follows_refresh {
                if use_display_link {
                    run_display_link = true;
                } else {
                    request_wayland_frame = true;
                }
            }
            if let Some(t) = exp {
                due = Some(due.map_or(t, |d| d.min(t)));
            }
        }

        if hidden {
            run_display_link = false;
            request_wayland_frame = false;
        }
        if use_display_link {
            self.set_display_link_running(run_display_link);
            if run_display_link && !self.has_display_link() {
                let next = now + animation_interval;
                due = Some(due.map_or(next, |d| d.min(next)));
                redraw = true;
            }
        } else if request_wayland_frame {
            redraw = true;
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

        // 高频滚动合帧到期：按累计类别统一分发一次重绘（若已有其它待绘请求则并入该帧）。
        if let Some(at) = self.runtime_caches.timers.scroll_redraw_at {
            if now >= at {
                self.runtime_caches.timers.scroll_redraw_at = None;
                if let Some(kind) = self.runtime_caches.timers.scroll_pending.take() {
                    self.dispatch_scroll_redraw(kind);
                }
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
        } else if scrollbar_only_redraw
            || spinner_only_redraw
            || agent_status_only_redraw
            || about_logo_damage.is_some()
        {
            let mut combined = frame_damage::FrameDamage::None;
            if blink_redraw {
                let blink_rects = self.blink.rects.borrow();
                if blink_rects.is_empty() {
                    combined.mark_full();
                } else {
                    for &rect in blink_rects.iter() {
                        combined.add_rect(rect);
                    }
                }
            }
            if scrollbar_only_redraw {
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
            if spinner_only_redraw && !self.collect_spinner_damage(&mut combined) {
                combined.mark_full();
            }
            if agent_status_only_redraw && !self.add_agent_status_damage(&mut combined) {
                combined.mark_full();
            }
            if let Some(logo_rect) = about_logo_damage {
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
        } else if blink_redraw {
            self.request_redraw_inner(perf::RedrawCause::Timer, true, false);
        }
        due
    }

    /// 请求一次定时重绘并合并局部脏区：
    /// - 尚未标脏时以局部脏区发起绘制且保留 `scroll_blit` 基线；
    /// - 已有局部脏区时继续安全合并（若超 3 槽升级 `Full` 则同步失效 `scroll_blit`）；
    /// - 若本帧已有待绘的闪烁帧或 `Full` 脏区（如叠加在滚屏/PTY 帧上），升级为整帧并失效 `scroll_blit`，
    ///   避免丢掉任一方局部更新。
    pub(super) fn request_damage_rects(&mut self, rects: &[Rect]) {
        if rects.is_empty() {
            return;
        }
        // 任何额外局部更新都可能落在设置滚动单矩形裁切之外；取消裁切并回退整帧。
        self.runtime_caches.timers.raster_damage_override = None;
        let was_dirty = self.window_host.flags.dirty;
        if !was_dirty {
            self.request_redraw_inner(perf::RedrawCause::Timer, false, false);
            if self.window_host.flags.dirty {
                self.runtime_caches.timers.frame_damage = frame_damage::FrameDamage::None;
                for &rect in rects {
                    self.runtime_caches.timers.frame_damage.add_rect(rect);
                }
                if matches!(
                    self.runtime_caches.timers.frame_damage,
                    frame_damage::FrameDamage::Full
                ) {
                    self.runtime_caches.render_cache.scroll_blit.invalidate_content();
                }
            }
        } else if matches!(
            self.runtime_caches.timers.frame_damage,
            frame_damage::FrameDamage::Partial(_)
        ) || (!self.blink.only_redraw
            && matches!(
                self.runtime_caches.timers.frame_damage,
                frame_damage::FrameDamage::None
            )
            && !self.runtime_caches.render_cache.scroll_blit.content_invalidated)
        {
            // 已有局部脏区或纯净滚动/PTY 待绘：直接并入局部脏区以保留 `scroll_blit` 合并机会。
            for &rect in rects {
                self.runtime_caches.timers.frame_damage.add_rect(rect);
            }
            if matches!(
                self.runtime_caches.timers.frame_damage,
                frame_damage::FrameDamage::Full
            ) {
                self.runtime_caches.render_cache.visual_diff.clear_primed();
                self.runtime_caches.render_cache.scroll_blit.invalidate_content();
            }
        } else if self.blink.only_redraw {
            self.blink.only_redraw = false;
            let mut merged = frame_damage::FrameDamage::None;
            for &rect in self.blink.rects.borrow().iter() {
                merged.add_rect(rect);
            }
            for &rect in rects {
                merged.add_rect(rect);
            }
            if matches!(merged, frame_damage::FrameDamage::Full) {
                self.runtime_caches.timers.frame_damage = merged;
                self.runtime_caches.render_cache.visual_diff.clear_primed();
                self.runtime_caches.render_cache.scroll_blit.invalidate_content();
                return;
            }
            self.runtime_caches.timers.frame_damage = merged;
        } else {
            self.blink.only_redraw = false;
            self.runtime_caches.timers.frame_damage.mark_full();
            self.runtime_caches.render_cache.visual_diff.clear_primed();
            self.runtime_caches.render_cache.scroll_blit.invalidate_content();
        }
    }

    /// 是否存在会跨越局部脏区边界的浮层或全局过渡动画（供各局部脏区判定共用）。
    pub(super) fn has_blocking_overlay_for_partial_damage(&self) -> bool {
        if self.settings.open
            || self.window_host.flags.is_settings_window
            || self.tabs_state.agent_panel.motion.is_some()
            || self.tabs_state.agent_panel.popover_entered.is_some()
            || self.tabs_state.agent_panel.popover_anchor.is_some()
            || self.tabs_state.agent_panel.popover_leaving.is_some()
            || self.tabs_state.agent_panel.session_history.entered_at.is_some()
            || self.window_host.confirm.is_some()
            || self.window_host.confirm_leaving.is_some()
            || self.window_host.popup_menu.is_some()
            || self.tabs_state.search_state.command_palette.is_some()
            || self.tabs_state.search_state.command_palette_leaving.is_some()
        {
            return true;
        }
        let tooltip = &self.tabs_state.header_state.hover_state.tooltip;
        tooltip.leaving.is_some()
            || tooltip
                .since
                .is_some_and(|s| s.elapsed() >= TOOLTIP_DELAY && self.tooltip_opacity() < 1.0)
    }

    /// 设置页（浮层卡片或独立设置窗口）内部的局部帧是否被弹出层/过渡动画阻塞。
    fn has_blocking_overlay_for_settings_partial_damage(&self) -> bool {
        self.settings_outer_overlay_active()
            || self.settings.has_active_animation()
            || self
                .runtime_caches
                .render_cache
                .prev_frame_had_settings_outer_overlay
    }

    /// 主窗口中的设置浮层当前是否具备局部帧条件（背景快照完整覆盖当前窗口且无阻塞浮层/过渡）。
    fn settings_overlay_partial_ready(&self) -> bool {
        if !self.settings.open
            || self.window_host.flags.is_settings_window
            || self.has_blocking_overlay_for_settings_partial_damage()
        {
            return false;
        }
        let (w, h) = self.window_host.window_geometry.window_size;
        let full = Rect::new(0.0, 0.0, w, h);
        let scale = self
            .window_host
            .renderer
            .as_ref()
            .map_or(1.0, |renderer| renderer.scale());
        crate::view::settings_backdrop_covers(self, full, scale)
    }

    /// 按当前作用域判断局部帧是否被阻塞；设置浮层另需背景快照可用。
    pub(super) fn partial_blocked_for_scope(&self) -> bool {
        match self.partial_scope() {
            PartialScope::MainWindow => self.has_blocking_overlay_for_partial_damage(),
            PartialScope::SettingsOverlay => !self.settings_overlay_partial_ready(),
            PartialScope::SettingsWindow => self.has_blocking_overlay_for_settings_partial_damage(),
        }
    }

    /// 设置浮层作用域的 damage 矩形是否都在卡片（含阴影外扩）范围内。
    fn settings_overlay_rect_allowed(&self, rect: Rect) -> bool {
        let allowed = crate::view::settings_overlay_shadow_rect(self);
        let clipped = rect.intersect(allowed);
        clipped.w >= rect.w - 0.5 && clipped.h >= rect.h - 0.5
    }

    /// 将 Agent 状态圆点呼吸动画的精确局部脏区写入 `damage`；
    /// 按键独立提交圆点矩形（超槽位预算时退化为顶栏/侧栏各自外包盒，仍避免跨区放大为整窗）；
    /// 尚未采集到任何圆点时回退为整条顶栏/侧栏。存在浮层/动画时返回 `false` 以回退整帧。
    fn add_agent_status_damage(&self, damage: &mut frame_damage::FrameDamage) -> bool {
        if !self.animations_enabled()
            || self.is_hidden()
            || self.has_blocking_overlay_for_partial_damage()
        {
            return false;
        }
        let header_dots = &self.runtime_caches.render_cache.animated_header_dots;
        let sidebar_dots = &self.runtime_caches.render_cache.animated_sidebar_dots;
        if push_animated_dot_damage(header_dots, sidebar_dots, damage) {
            return true;
        }
        let width = self.window_host.window_geometry.window_size.0;
        damage.add_rect(Rect::new(0.0, 0.0, width, HEADER_HEIGHT));
        if let Some(sidebar) = self.agent_sidebar_card_rect() {
            damage.add_rect(sidebar);
        }
        true
    }

    /// 提示条（含悬停展示、退场与淡入）是否可能跨越设置卡片边界，导致卡片裁切失效。
    fn tooltip_blocks_settings_damage(&self) -> bool {
        let hover = &self.tabs_state.header_state.hover_state;
        hover.tooltip.shown
            || hover.tooltip.leaving.is_some()
            || hover.tooltip.since.is_some_and(|s| s.elapsed() >= TOOLTIP_DELAY)
            || self.tooltip_opacity() > 0.01
    }

    /// 是否存在可能画在设置浮层卡片之外的浮层或提示条（不含卡片内部的开关/分段滑块动画）。
    fn settings_outer_overlay_active(&self) -> bool {
        self.window_host.confirm.is_some()
            || self.window_host.confirm_leaving.is_some()
            || self.window_host.popup_menu.is_some()
            || self.tabs_state.search_state.command_palette.is_some()
            || self.tabs_state.search_state.command_palette_leaving.is_some()
            || self.tooltip_blocks_settings_damage()
    }

    /// 设置滚动时提交给渲染器的单矩形光栅范围；被浮层/动画阻塞时返回 `None`（回退整窗）。
    fn settings_scroll_raster_rect(&self) -> Option<Rect> {
        if self.partial_blocked_for_scope() {
            return None;
        }
        crate::view::settings_scroll_raster_rect(self)
    }

    /// 设置浮层打开且底层背景快照命中时，本帧仅重绘设置卡片（含阴影外扩）的脏区。
    ///
    /// 任何可能改动卡片外像素的浮层/提示条出现，或上一帧曾绘出卡片外像素时返回 `None`，回退整窗重绘。
    fn settings_card_only_damage_rect(&self, scale: f32) -> Option<Rect> {
        if !self.settings.open
            || self.window_host.flags.is_settings_window
            || self.settings_outer_overlay_active()
            || self
                .runtime_caches
                .render_cache
                .prev_frame_had_settings_outer_overlay
        {
            return None;
        }
        let (win_w, win_h) = self.window_host.window_geometry.window_size;
        let full = Rect::new(0.0, 0.0, win_w, win_h);
        crate::view::settings_backdrop_covers(self, full, scale)
            .then(|| crate::view::settings_overlay_shadow_rect(self).intersect(full))
    }

    /// 收集顶栏各标签的视觉签名（几何 + 每标签 hash，写入复用缓冲）；布局几何未就绪时返回 `None`。
    fn collect_header_visual_rows(&self, out: &mut Vec<visual_diff::VisualRow>) -> Option<u64> {
        out.clear();
        let tabs = &self.tabs_state.tabs;
        let tab_rects = &self.tabs_state.header_state.tab_rects;
        if tabs.len() != tab_rects.len() || tabs.is_empty() {
            return None;
        }
        if self.tabs_state.search_state.rename.is_some() {
            return None;
        }
        let win_w = self.window_host.window_geometry.window_size.0;
        let header_strip = Rect::new(0.0, 0.0, win_w, HEADER_HEIGHT);
        let clip = self
            .tabs_state
            .header_state
            .tab_area
            .intersect(header_strip);
        let hover = self.tabs_state.header_state.hover_state.hover;
        let mut geom = visual_diff::VisualHasher::new(0x4844_525f_4745_4f4d);
        geom.rect(header_strip)
            .rect(self.header_rect())
            .rect(self.tabs_state.header_state.tab_area)
            .f32(self.tabs_state.header_state.tab_scroll)
            .f32(self.theme_state.fonts.ui)
            .u64(self.tabs_state.active as u64)
            .bool(self.per_pixel_transparent())
            .u64(std::sync::Arc::as_ptr(&self.theme_state.palette) as usize as u64)
            .bool(crate::i18n::is_en());
        out.reserve(tabs.len());
        for (i, tab) in tabs.iter().enumerate() {
            let meta = self.tab_header_meta(tab.id);
            let snap = self.pane_agent_snapshot(tab.id);
            let heading = if !tab.name.is_empty() {
                tab.name.as_str()
            } else {
                let agent = snap.and_then(|s| s.agent_name.as_deref());
                crate::app::agent_panel::resolve_agent_pane_heading(agent, &tab.title, tab.label())
            };
            let badge_count = meta.map_or(0, |m| m.agent_badges.len());
            geom.u64(u64::from(tab.id))
                .rect(tab_rects[i])
                .str(heading)
                .u64(badge_count as u64);

            let mut h = visual_diff::VisualHasher::new(0x5441_425f_524f_5700);
            h.u64(u64::from(tab.id))
                .u64(i as u64)
                .bool(i == self.tabs_state.active)
                .bool(self.is_tab_pinned(i))
                .bool(tab.ended.is_some())
                .str(heading);
            if let Some(env) = self.tab_session_env_name(tab) {
                h.u8(1).str(env);
            } else {
                h.u8(0);
            }
            h.bool(matches!(
                hover,
                Some(HeaderHit::Tab(j) | HeaderHit::Close(j) | HeaderHit::Unpin(j)) if j == i
            ));
            h.u8(self.tab_number_hint(i).map_or(0, |c| c as u8));
            if let Some((id, field)) = self.tabs_state.search_state.rename.as_deref() {
                if *id == tab.id {
                    h.u8(1).str(field.text());
                } else {
                    h.u8(0);
                }
            } else {
                h.u8(0);
            }
            if let Some(meta) = meta {
                h.u8(1).u32(meta.agent_badges.len() as u32);
                for badge in &meta.agent_badges {
                    hash_agent_icon(&mut h, &badge.icon);
                    h.u8(badge.visual_state as u8);
                }
                h.u8(meta.visual_state.map(|s| s as u8).unwrap_or(u8::MAX));
            } else {
                h.u8(0);
            }
            h.u8(crate::app::ipc_ops::group_effective_mark(tab)
                .map(|m| m as u8)
                .unwrap_or(u8::MAX));
            if let Some(snap) = snap {
                h.u8(1).u8(snap.progress.unwrap_or(u8::MAX));
            } else {
                h.u8(0);
            }
            let rect = tab_rects[i].inset(-1.0, -1.0).intersect(clip);
            out.push(visual_diff::VisualRow {
                rect,
                hash: h.finish(),
            });
        }
        Some(geom.finish())
    }

    /// 收集左侧 Agent 侧栏可见行的视觉签名（写入复用缓冲）；布局未稳定/浮层动画中返回 `None`。
    fn collect_sidebar_visual_rows(
        &mut self,
        out: &mut Vec<visual_diff::VisualRow>,
    ) -> Option<u64> {
        out.clear();
        let visible_w = self.agent_sidebar_visible_w();
        if visible_w <= 0.0 {
            return Some(0);
        }
        let win_h = self.window_host.window_geometry.window_size.1.max(0.0);
        let panel = self.agent_sidebar_card_rect()?;
        let clip = panel.intersect(Rect::new(0.0, 0.0, visible_w, win_h));
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return Some(0);
        }
        self.ensure_agent_panel_entries();
        let picking_target = self.tabs_state.agent_panel.pending_payload.is_some();
        let list_top = if picking_target {
            HEADER_HEIGHT + crate::theme::SIDEBAR_HEADER + 6.0
        } else {
            HEADER_HEIGHT
        };
        let list_rect = Rect::new(
            panel.x + 6.0,
            list_top,
            (panel.w - 12.0).max(60.0),
            (panel.bottom() - list_top - 8.0).max(40.0),
        );
        let list_clip = list_rect.intersect(clip);
        let entries = &self.tabs_state.agent_panel.cached_entries;
        let mut geom = visual_diff::VisualHasher::new(0x5349_4445_5f47_454f);
        geom.rect(panel)
            .rect(clip)
            .rect(list_rect)
            .f32(self.tabs_state.agent_panel.scroll)
            .bool(picking_target)
            .u64(entries.len() as u64)
            .f32(self.theme_state.fonts.ui)
            .f32(self.theme_state.fonts.ui_small)
            .u64(std::sync::Arc::as_ptr(&self.theme_state.palette) as usize as u64)
            .bool(crate::i18n::is_en());
        for entry in entries {
            geom.u64(u64::from(entry.pane_id)).u64(entry.tab_idx as u64);
        }
        let hover = self.tabs_state.agent_panel.hover;
        let keyboard_focus = !picking_target && self.focus == Focus::AgentPanel;
        out.reserve(entries.len());
        let mut y = list_rect.y - self.tabs_state.agent_panel.scroll;
        for (idx, entry) in entries.iter().enumerate() {
            let row = Rect::new(list_rect.x, y, list_rect.w, crate::app::agent_panel::AGENT_PANEL_ROW_H);
            y += crate::app::agent_panel::AGENT_PANEL_ROW_H + crate::app::agent_panel::AGENT_PANEL_ROW_GAP;
            if row.bottom() <= list_rect.y || row.y >= list_rect.bottom() {
                continue;
            }
            let row_hovered = matches!(
                hover,
                Some(
                    crate::app::agent_panel::AgentPanelHit::Row(id)
                        | crate::app::agent_panel::AgentPanelHit::SendTarget(id)
                        | crate::app::agent_panel::AgentPanelHit::Approve(id)
                ) if id == entry.pane_id
            );
            let in_selection =
                idx == self.tabs_state.agent_panel.selected && (picking_target || keyboard_focus);
            let mut h = visual_diff::VisualHasher::new(0x4147_454e_545f_524f);
            h.u64(u64::from(entry.pane_id))
                .u64(entry.tab_idx as u64)
                .bool(entry.is_active)
                .bool(entry.ended)
                .bool(entry.has_agent)
                .str(&entry.heading)
                .u8(entry.visual_state as u8)
                .u8(entry.mark.map(|m| m as u8).unwrap_or(u8::MAX))
                .u8(entry.status_kind.map(|k| k as u8).unwrap_or(u8::MAX))
                .u8(entry.progress.unwrap_or(u8::MAX))
                .bool(in_selection)
                .bool(keyboard_focus)
                .bool(self.window_host.flags.focused && self.focus == Focus::AgentPanel)
                .bool(row_hovered)
                .bool(picking_target)
                .bool(self.is_pane_locked(entry.pane_id))
                .bool(self.is_approve_cooling_down(entry.pane_id));
            if let Some(env) = entry.env_name {
                h.u8(1).str(env);
            } else {
                h.u8(0);
            }
            if let Some(icon) = entry.agent_icon.as_ref() {
                h.u8(1);
                hash_agent_icon(&mut h, icon);
            } else {
                h.u8(0);
            }
            let rect = row.inset(-1.0, -1.0).intersect(list_clip);
            out.push(visual_diff::VisualRow {
                rect,
                hash: h.finish(),
            });
        }
        Some(geom.finish())
    }

    /// 收集设置页可见通用设置行的视觉签名（写入复用缓冲）；页面/布局未就绪或不支持差分时返回 `None`。
    fn collect_settings_visual_rows(
        &self,
        out: &mut Vec<visual_diff::VisualRow>,
    ) -> Option<u64> {
        out.clear();
        if !crate::view::settings_visual_diff_supported(self) {
            return None;
        }
        let layout = crate::view::settings_layout_geom(self);
        if self.runtime_caches.render_cache.settings_row_layout_geom != Some(layout) {
            return None;
        }
        let stored = &self.runtime_caches.render_cache.settings_row_rects;
        let mut geom = visual_diff::VisualHasher::new(0x5345_5454_4449_4646);
        geom.u64(layout);
        out.reserve(stored.len());
        for &(key, rect) in stored {
            geom.u32(key as u32).rect(rect);
            out.push(visual_diff::VisualRow {
                rect,
                hash: crate::view::settings_row_state_hash(self, key),
            });
        }
        Some(geom.finish())
    }

    /// 在非 PTY 整帧绘制完成后同步刷新行级视觉差分基准，消除下次状态变化时的冷启动整帧。
    fn prime_visual_diff_after_full_frame(&mut self) {
        let scope = self.partial_scope();
        let mut scratch =
            std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
        if scope != PartialScope::MainWindow {
            if let Some(geom) = self.collect_settings_visual_rows(&mut scratch) {
                self.runtime_caches
                    .render_cache
                    .visual_diff
                    .settings
                    .prime_from(geom, &mut scratch);
            } else {
                self.runtime_caches.render_cache.visual_diff.settings.invalidate();
            }
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            return;
        }
        if self.has_blocking_overlay_for_partial_damage() {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.runtime_caches.render_cache.visual_diff.invalidate();
            return;
        }
        if let Some(geom) = self.collect_header_visual_rows(&mut scratch) {
            self.runtime_caches
                .render_cache
                .visual_diff
                .header
                .prime_from(geom, &mut scratch);
        } else {
            self.runtime_caches.render_cache.visual_diff.header.invalidate();
        }
        if let Some(geom) = self.collect_sidebar_visual_rows(&mut scratch) {
            self.runtime_caches
                .render_cache
                .visual_diff
                .sidebar
                .prime_from(geom, &mut scratch);
        } else {
            self.runtime_caches.render_cache.visual_diff.sidebar.invalidate();
        }
        self.runtime_caches.render_cache.visual_diff.scratch = scratch;
    }

    /// 提交行级视觉差分结果：几何变化或溢出整帧时回退并标记 primed；局部变化按脏区排入。
    fn commit_visual_diff(&mut self, geometry_ok: bool, combined: frame_damage::FrameDamage) {
        if !geometry_ok {
            self.request_redraw_with(perf::RedrawCause::Timer);
            self.runtime_caches.render_cache.visual_diff.mark_primed();
            return;
        }
        match combined {
            frame_damage::FrameDamage::Partial(rects) if !rects.is_empty() => {
                self.request_damage_rects(rects.as_slice());
                self.runtime_caches.render_cache.visual_diff.mark_primed();
            }
            frame_damage::FrameDamage::Partial(_) | frame_damage::FrameDamage::None => {}
            frame_damage::FrameDamage::Full => {
                self.request_redraw_with(perf::RedrawCause::Timer);
                self.runtime_caches.render_cache.visual_diff.mark_primed();
            }
        }
    }

    /// 尝试用顶栏/侧栏或设置页行级视觉差分替代整帧重绘。
    pub(crate) fn try_queue_visual_diff(&mut self) {
        let scope = self.partial_scope();
        if scope != PartialScope::MainWindow {
            if self.partial_blocked_for_scope() {
                self.request_redraw_with(perf::RedrawCause::Timer);
                return;
            }
            let mut scratch =
                std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
            let Some(settings_geom) = self.collect_settings_visual_rows(&mut scratch) else {
                self.runtime_caches.render_cache.visual_diff.scratch = scratch;
                self.request_redraw_with(perf::RedrawCause::Timer);
                return;
            };
            let mut combined = frame_damage::FrameDamage::None;
            let geometry_ok = self
                .runtime_caches
                .render_cache
                .visual_diff
                .settings
                .diff_from(settings_geom, &mut scratch, &mut combined);
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            if geometry_ok
                && scope == PartialScope::SettingsOverlay
                && let frame_damage::FrameDamage::Partial(rects) = &combined
                && rects.iter().any(|rect| !self.settings_overlay_rect_allowed(*rect))
            {
                combined.mark_full();
            }
            self.commit_visual_diff(geometry_ok, combined);
            return;
        }
        if self.has_blocking_overlay_for_partial_damage() {
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        }
        let mut scratch =
            std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
        let Some(header_geom) = self.collect_header_visual_rows(&mut scratch) else {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        };
        let mut combined = frame_damage::FrameDamage::None;
        let header_ok = self
            .runtime_caches
            .render_cache
            .visual_diff
            .header
            .diff_from(header_geom, &mut scratch, &mut combined);
        let Some(sidebar_geom) = self.collect_sidebar_visual_rows(&mut scratch) else {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        };
        let sidebar_ok = self
            .runtime_caches
            .render_cache
            .visual_diff
            .sidebar
            .diff_from(sidebar_geom, &mut scratch, &mut combined);
        self.runtime_caches.render_cache.visual_diff.scratch = scratch;
        self.commit_visual_diff(header_ok && sidebar_ok, combined);
    }

    /// 把当前可见转菊花/不确定进度条已登记的精确矩形加入 `damage`。
    ///
    /// 任一活动目标尚未被视图记录过矩形（首帧/布局刚变化）或处于阻塞浮层时返回 `false`，
    /// 调用方回退整帧重绘。
    fn collect_spinner_damage(&self, damage: &mut frame_damage::FrameDamage) -> bool {
        if !self.animations_enabled()
            || self.is_hidden()
            || self.partial_blocked_for_scope()
        {
            return false;
        }
        let targets = self.spinner_targets();
        let activity = &self.runtime_caches.render_cache.activity;
        let mut added = false;
        let add_recorded = |slot: activity::ActivitySlot,
                            kind: activity::ActivityKind,
                            damage: &mut frame_damage::FrameDamage| {
            if let Some(rec) = activity.get(slot)
                && rec.kind == kind
            {
                damage.add_rect(rec.rect);
                true
            } else {
                false
            }
        };
        if targets.header {
            let connect = matches!(
                self.runtime_caches.probes.pending_connect_menu,
                Some(super::ui_state::PendingConnectPopup::Header(_))
            );
            let new_agent = self.runtime_caches.probes.agents_probe_started_at.is_some()
                && self.runtime_caches.probes.pending_new_agent_tab_menu.is_some();
            if connect {
                if !add_recorded(activity::ActivitySlot::HeaderConnect, activity::ActivityKind::Spinner, damage) {
                    return false;
                }
                added = true;
            }
            if new_agent {
                if !add_recorded(activity::ActivitySlot::HeaderNewAgent, activity::ActivityKind::Spinner, damage) {
                    return false;
                }
                added = true;
            }
        }
        if targets.inline {
            if !add_recorded(activity::ActivitySlot::InlineAgentDetect, activity::ActivityKind::Spinner, damage) {
                return false;
            }
            added = true;
        }
        if targets.toast {
            let Some(toast_rect) = self.runtime_caches.render_cache.toast_damage_rect else {
                return false;
            };
            damage.add_rect(toast_rect);
            added = true;
        }
        if targets.settings {
            #[cfg(target_os = "macos")]
            let shell_busy = self.settings.shell_command_busy;
            #[cfg(not(target_os = "macos"))]
            let shell_busy = false;
            if shell_busy {
                if !add_recorded(activity::ActivitySlot::SettingsIntegrationShell, activity::ActivityKind::IndeterminateBar, damage) {
                    return false;
                }
                added = true;
            }
            if self.settings.agent_skill_busy {
                if !add_recorded(activity::ActivitySlot::SettingsIntegrationSkill, activity::ActivityKind::IndeterminateBar, damage) {
                    return false;
                }
                added = true;
            }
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
            if about_indeterminate {
                if !add_recorded(activity::ActivitySlot::SettingsAbout, activity::ActivityKind::IndeterminateBar, damage) {
                    return false;
                }
                added = true;
            }
        }
        added
    }

    /// 返回用于刷新右上角 Toast / 上传进度条的局部脏区（向左预留 48px 吸收数字/速率宽度波动）。
    pub(super) fn toast_progress_damage_rect(&self) -> Option<Rect> {
        if self.has_blocking_overlay_for_partial_damage() {
            return None;
        }
        let prev = self.runtime_caches.render_cache.toast_damage_rect?;
        let (win_w, win_h) = self.window_host.window_geometry.window_size;
        let win = Rect::new(0.0, 0.0, win_w, win_h);
        let expanded = Rect::new(prev.x - 48.0, prev.y, prev.w + 48.0, prev.h).intersect(win);
        (expanded.w > 0.0 && expanded.h > 0.0).then_some(expanded)
    }
}

fn hash_agent_icon(h: &mut visual_diff::VisualHasher, icon: &crate::app::agent_panel::AgentBadgeIcon) {
    use crate::app::agent_panel::AgentBadgeIcon;
    match icon {
        AgentBadgeIcon::Builtin(kind) => {
            h.u8(0).u32(*kind as u32);
        }
        AgentBadgeIcon::Custom(name) => {
            h.u8(1).str(name);
        }
    }
}

/// 将 `scroll_blit` 的局部脏区与外部局部脏区（如顶栏圆点/转菊花）安全合并。
///
/// 若外部脏区与像素搬移区域 `scroll_area` 相交，或合并后超过 16 槽 / 60% 面积上限，则返回 `None` 退回整帧。
fn merge_scroll_blit_with_pending_damage(
    scroll_area: Option<Rect>,
    blit_damage: &frame_damage::DamageRects,
    extra: &frame_damage::DamageRects,
    window: Rect,
) -> Option<frame_damage::DamageRects> {
    if let Some(area) = scroll_area {
        for &rect in extra.iter() {
            let hit = rect.intersect(area);
            if hit.w > 0.0 && hit.h > 0.0 {
                return None;
            }
        }
    }
    let mut combined = frame_damage::FrameDamage::None;
    for &rect in blit_damage.iter() {
        combined.add_rect(rect);
    }
    for &rect in extra.iter() {
        combined.add_rect(rect);
    }
    match combined.resolve(window) {
        frame_damage::ResolvedDamage::Partial(rects) => Some(rects),
        frame_damage::ResolvedDamage::Full => None,
    }
}

/// 清理过期高亮记录并计算下一帧刷新调度。
fn tick_flash_map(
    map: &mut std::collections::HashMap<u16, Instant>,
    duration: Duration,
    now: Instant,
    frame_interval: Duration,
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
            expire = Some(now + frame_interval);
            redraw = true;
        }
    }
    (redraw, run_display_link, expire)
}

/// 持续转菊花/不确定态进度条的绘制间隔（约 30fps，与 Winc `SPIN_INTERVAL` 一致）。
const SPINNER_FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// 纯 PTY 突发输出合并的目标节拍（约 60Hz）。
const PTY_TARGET_INTERVAL: Duration = Duration::from_micros(16_667);

/// 计算纯 PTY 突发输出合并的目标帧间隔：按 `VSync` 整数倍取不小于 60Hz 且最接近 60Hz 的节拍。
///
/// 例：60Hz/30Hz 保持原生；90Hz 取 1×；120Hz 取 2× = 60Hz；144Hz 取 2× = 72Hz；
/// 165Hz 取 2× = 82.5Hz；240Hz 取 4× = 60Hz。
pub(crate) fn pty_frame_interval_for(native: Duration) -> Duration {
    let native_ns = native.as_nanos().max(1);
    let target_ns = PTY_TARGET_INTERVAL.as_nanos();
    if native_ns >= target_ns {
        return native;
    }
    let stride = (target_ns / native_ns).max(1);
    let stride_u32 = u32::try_from(stride).unwrap_or(u32::MAX);
    native.saturating_mul(stride_u32)
}

/// 判断当前 `VSync` 回调距上次绘制是否过近，应延后至下一 `VSync` 合并绘制纯 PTY 帧。
///
/// 预留 2ms `VSync` 抖动容差，确保 120Hz 屏幕按「隔一帧画一帧」稳定落在 ~60Hz。
#[cfg(any(target_os = "macos", test))]
pub(crate) fn should_defer_pty_vsync(elapsed: Duration, pty_interval: Duration) -> bool {
    elapsed < pty_interval.saturating_sub(Duration::from_millis(2))
}

/// 判断窗口当前是否需要安排 Agent 状态动画定时唤醒（失焦、最小化或完全遮挡时 0 FPS 停帧）。
pub(crate) const fn should_schedule_agent_anim_wake(
    animations: bool,
    focused: bool,
    minimized: bool,
    occluded: bool,
    has_animated: bool,
) -> bool {
    animations && focused && !minimized && !occluded && has_animated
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

/// 将分键记录的呼吸状态圆点写入 `damage`；若无任何记录返回 `false`。
/// 槽位总和落在剩余预算内时逐个提交精确小矩形，否则退化为顶栏/侧栏各自外包盒（避免 4+ 圆点放大为整窗）。
fn push_animated_dot_damage(
    header_dots: &ui_state::AnimatedDotSlots,
    sidebar_dots: &ui_state::AnimatedDotSlots,
    damage: &mut frame_damage::FrameDamage,
) -> bool {
    let h_len = header_dots.len();
    let s_len = sidebar_dots.len();
    if h_len == 0 && s_len == 0 {
        return false;
    }
    let existing = match damage {
        frame_damage::FrameDamage::Partial(rects) => rects.len(),
        _ => 0,
    };
    let remaining = frame_damage::MAX_PARTIAL_RECTS.saturating_sub(existing);
    if h_len + s_len <= remaining {
        header_dots.add_to_damage(damage);
        sidebar_dots.add_to_damage(damage);
    } else {
        if let Some(r) = header_dots.union_all() {
            damage.add_rect(r);
        }
        if let Some(r) = sidebar_dots.union_all() {
            damage.add_rect(r);
        }
    }
    true
}

/// 计算滚动重绘需要推迟到的下一帧边界：Wayland 由合成器帧回调自然节流（立即派发），
/// 其他平台距上一帧不足一个刷新间隔时返回截止时刻，否则立即出帧。
fn scroll_redraw_deadline_for(
    waits_for_wayland_callback: bool,
    last_draw: Option<Instant>,
    now: Instant,
    frame_interval: Duration,
) -> Option<Instant> {
    if waits_for_wayland_callback {
        return None;
    }
    scroll_redraw_deadline(last_draw, now, frame_interval)
}

/// 计算滚动重绘需要推迟到的下一帧边界：距上一帧不足一个刷新间隔时返回截止时刻，否则立即出帧。
fn scroll_redraw_deadline(
    last_draw: Option<Instant>,
    now: Instant,
    frame_interval: Duration,
) -> Option<Instant> {
    let due = last_draw? + frame_interval;
    (now < due).then_some(due)
}

#[cfg(test)]
mod tests {
    use super::{
        pty_frame_interval_for, scroll_redraw_deadline, scroll_redraw_deadline_for,
        should_defer_pty_vsync, should_redraw_on_unoccluded, should_schedule_agent_anim_wake,
    };
    use crate::app::ScrollRedrawKind;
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
        let mut combined = super::frame_damage::FrameDamage::None;
        let header_dot = cpui_render::Rect::new(120.0, 10.0, 14.0, 14.0);
        let sidebar_dot = cpui_render::Rect::new(180.0, 96.0, 13.0, 13.0);
        let cursor_blink = cpui_render::Rect::new(320.0, 240.0, 10.0, 20.0);
        combined.add_rect(cursor_blink);
        combined.add_rect(header_dot);
        combined.add_rect(sidebar_dot);
        match combined.resolve(cpui_render::Rect::new(0.0, 0.0, 1280.0, 800.0)) {
            super::frame_damage::ResolvedDamage::Partial(rects) => {
                assert_eq!(rects.len(), 3);
            }
            super::frame_damage::ResolvedDamage::Full => {
                panic!("expected partial damage for header dot + sidebar dot + cursor blink");
            }
        }
    }

    #[test]
    fn merge_scroll_blit_with_pending_damage_allows_disjoint_and_rejects_overlap_or_overflow() {
        use super::frame_damage::DamageRects;
        use cpui_render::Rect;

        let window = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let scroll_area = Some(Rect::new(0.0, 44.0, 1280.0, 756.0));
        let mut blit = DamageRects::default();
        blit.push_if_room(Rect::new(0.0, 780.0, 1280.0, 20.0));

        // 1. 顶栏圆点不与 scroll_area 相交，合并后共 2 槽，允许局部搬移。
        let mut header_dot = DamageRects::default();
        header_dot.push_if_room(Rect::new(120.0, 10.0, 14.0, 14.0));
        let merged =
            super::merge_scroll_blit_with_pending_damage(scroll_area, &blit, &header_dot, window)
                .expect("disjoint header dot should merge with scroll blit");
        assert_eq!(merged.len(), 2);

        // 2. 与 scroll_area 重叠的脏区必须退回整帧，防止残影。
        let mut overlap = DamageRects::default();
        overlap.push_if_room(Rect::new(10.0, 100.0, 20.0, 20.0));
        assert!(
            super::merge_scroll_blit_with_pending_damage(scroll_area, &blit, &overlap, window)
                .is_none()
        );

        // 3. 合并后超过 16 槽必须退回整帧。
        let mut too_many = DamageRects::default();
        for i in 0..super::frame_damage::MAX_PARTIAL_RECTS {
            assert!(too_many.push_if_room(Rect::new(i as f32 * 40.0, 4.0, 10.0, 10.0)));
        }
        assert!(
            super::merge_scroll_blit_with_pending_damage(scroll_area, &blit, &too_many, window)
                .is_none()
        );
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
        use super::frame_damage::{FrameDamage, ResolvedDamage};
        use super::ui_state::AnimatedDotSlots;
        use cpui_render::Rect;

        let window = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let header = AnimatedDotSlots::default();
        let sidebar = AnimatedDotSlots::default();

        // 无记录返回 false 以走整条顶栏/侧栏兜底。
        let mut d = FrameDamage::None;
        assert!(!super::push_animated_dot_damage(&header, &sidebar, &mut d));

        // 两个相距很远的顶栏圆点 + 1 个侧栏圆点：保持 3 个独立小矩形，不膨胀为整条顶栏。
        header.record_union(1, Rect::new(40.0, 10.0, 14.0, 14.0));
        header.record_union(2, Rect::new(900.0, 10.0, 14.0, 14.0));
        sidebar.record_union(10, Rect::new(180.0, 120.0, 14.0, 14.0));
        let mut d = FrameDamage::None;
        assert!(super::push_animated_dot_damage(&header, &sidebar, &mut d));
        match d.resolve(window) {
            ResolvedDamage::Partial(rects) => assert_eq!(rects.len(), 3),
            ResolvedDamage::Full => panic!("expected 3 separate dot rects"),
        }

        // 1 个闪烁光标矩形 + 3 个圆点在 16 槽预算内仍保持 4 个独立小矩形。
        let mut d = FrameDamage::None;
        d.add_rect(Rect::new(400.0, 400.0, 10.0, 18.0));
        assert!(super::push_animated_dot_damage(&header, &sidebar, &mut d));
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
        assert!(super::push_animated_dot_damage(&header, &sidebar, &mut d));
        match d.resolve(window) {
            ResolvedDamage::Partial(rects) => assert_eq!(rects.len(), 16),
            ResolvedDamage::Full => panic!("expected 14 rects + 2 region unions"),
        }
    }

    #[test]
    fn scroll_blit_reset_clears_pending_scroll() {
        let mut sb = super::scroll_blit::ScrollBlitState {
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

}
