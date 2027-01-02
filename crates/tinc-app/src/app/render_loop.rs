//! 帧调度、VSync `DisplayLink`、界面重绘与定时唤醒循环。

mod damage;
mod frame;
mod settings_damage;
mod visual_diff;
mod wake;

#[cfg(test)]
mod tests;

use super::*;
use damage::{pty_frame_interval_for, scroll_redraw_deadline_for, should_redraw_on_unoccluded};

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
                    || self
                        .runtime_caches
                        .render_cache
                        .scroll_blit
                        .content_invalidated));
        if force_full {
            self.runtime_caches
                .render_cache
                .scroll_blit
                .invalidate_content();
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
            .window_host
            .window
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
    pub(super) fn frame_interval(&self) -> Duration {
        self.runtime_caches.render_cache.window_cache.frame_interval
    }

    /// 返回纯 PTY 突发输出合并使用的帧间隔（高刷屏上限 60Hz，低刷屏保持原生刷新率）。
    pub(super) fn pty_frame_interval(&self) -> Duration {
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
        self.runtime_caches
            .render_cache
            .window_cache
            .wayland_frame_callback
    }

    /// 是否存在可用的硬件 `VSync` 显示链接（采用懒初始化：首次启动动画或高刷合并时再创建）。
    fn has_display_link(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.window_host.window.is_some()
                && !self.window_host.platform_state.display_link_unavailable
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
                self.window_host.platform_state.display_link =
                    crate::macos::DisplayLink::new(window, move || {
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

    /// 按刷新率合并高频 PTY 输出重绘；空闲首帧立即绘制以保持输入零延迟。
    ///
    /// `clean_pty` 为真表示本轮仅收到单个可见窗格的纯净局部 `FromHelper::Frame`，
    /// 保留 `scroll_blit` 增量规划资格；为假时强制升级整帧。
    pub(super) fn schedule_pty_redraw(&mut self, clean_pty: bool) {
        let now = Instant::now();
        // 任何 PTY 更新都可能改变设置浮层下方的背景快照，必须取消纯滚动单矩形裁切。
        self.runtime_caches.timers.raster_damage_override = None;
        if !clean_pty {
            self.runtime_caches
                .render_cache
                .scroll_blit
                .invalidate_content();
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
                    self.runtime_caches
                        .render_cache
                        .scroll_blit
                        .invalidate_content();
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
                    self.runtime_caches.timers.pty_redraw_at = Some(
                        self.runtime_caches
                            .timers
                            .pty_redraw_at
                            .map_or(next, |cur| cur.min(next)),
                    );
                }
                return;
            }
        }
        self.runtime_caches.timers.pty_redraw_at = None;
        self.runtime_caches.timers.pty_pending_redraw = false;
        self.request_redraw_with(perf::RedrawCause::Pty);
    }
}
