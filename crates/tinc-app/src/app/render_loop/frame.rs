//! 单帧渲染流水线：`plan_frame` → `resolve_frame_damage` → `finish_frame`。

use crate::app::*;
use super::damage::merge_scroll_blit_with_pending_damage;
#[cfg(target_os = "macos")]
use super::damage::should_defer_pty_vsync;
use super::settings_damage::PartialScope;

struct FramePlan {
    pending_damage: frame_damage::FrameDamage,
    raster_damage_override: Option<Rect>,
    display_link_animation_tick: bool,
    pty_tick: bool,
    frame_start: Instant,
    t_redraw: Option<Instant>,
}

struct ResolvedFrameDamage {
    is_partial: bool,
    renderer_invalidated: bool,
    has_terminal_delta: bool,
    scrollbar_anim: bool,
    pty_full_draw: bool,
    damage_metrics: (usize, f32),
    submitted_partial_outside_body: bool,
    scroll_blit_cursor_sync: Option<(Option<Rect>, Option<Rect>)>,
    win_size: (f32, f32),
    window_rect: Rect,
    scale: f32,
}

impl TincApp {
    /// 浮层小网格与 Toast（消息 / 上传进度）是否正在播放进出场动效。
    ///
    /// 供 [`Self::has_active_transition_animation`] 与 [`Self::next_wake`] 共用，避免帧调度与
    /// `DisplayLink` 判定失步；额外保留 20ms 尾帧缓冲以确保终帧落到最终状态。
    pub(super) fn has_active_popup_animation(&self) -> bool {
        let settle = Duration::from_millis(20);
        let entering = [
            self.tabs_state.agent_panel.popover_entered.map(|(_, at)| at),
            self.tabs_state.agent_panel.session_history.entered_at,
            self.tabs_state
                .header_state
                .toast
                .error
                .is_some()
                .then_some(self.tabs_state.header_state.toast.entered)
                .flatten(),
            self.tabs_state.header_state.toolbar_entered.map(|(_, at)| at),
        ];
        let leaving = [
            self.tabs_state.agent_panel.popover_leaving.map(|(_, _, at)| at),
            self.tabs_state
                .header_state
                .toast
                .leaving
                .as_ref()
                .map(|(_, _, _, at)| *at),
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
                .transport_state
                .paste_state
                .upload_progress
                .as_deref()
                .and_then(paste::UploadProgress::visible_elapsed)
                .is_some_and(|vis| vis < agent_panel::POPUP_IN + settle)
    }

    /// 除「滚动条淡入/淡出/加宽」以外，是否还有其他过渡动画在播放。
    fn has_other_transition_animation(&self) -> bool {
        if !self.animations_enabled() {
            return false;
        }
        if matches!(self.pointer.drag, Drag::None) {
            if self
                .tabs_state
                .header_state
                .hover_state
                .tooltip
                .leaving
                .as_ref()
                .is_some_and(|(_, _, _, at)| at.elapsed() < TOOLTIP_FADE)
            {
                return true;
            }
            if self
                .tabs_state
                .header_state
                .hover_state
                .tooltip
                .since
                .is_some_and(|s| s.elapsed() >= TOOLTIP_DELAY && self.tooltip_opacity() < 1.0)
            {
                return true;
            }
        }
        if self
            .tabs_state
            .agent_panel
            .motion
            .is_some_and(|(_, at)| at.elapsed() < agent_panel::SIDEBAR_ANIM)
            || self.has_active_popup_animation()
            || self.settings.has_active_animation()
        {
            return true;
        }
        self.tabs_state
            .pane_ui
            .external_writes
            .values()
            .any(|at| at.elapsed() < EXTERNAL_WRITE_FLASH)
            || self
                .tabs_state
                .pane_ui
                .bell_flashes
                .values()
                .any(|at| at.elapsed() < BELL_FLASH)
    }

    /// 当前是否有需要按原生刷新节奏推进的过渡动画（用于决定是否保持 `DisplayLink` 运行）。
    pub(super) fn has_active_transition_animation(&self) -> bool {
        if !self.animations_enabled() {
            return false;
        }
        self.has_other_transition_animation()
            || self
                .runtime_caches
                .render_cache
                .scrollbars
                .has_active_animation()
    }

    /// 当前是否有可见的转菊花/不确定态进度条动画（单独按约 30fps 驱动，不占 `DisplayLink`）。
    pub(super) fn has_active_spinner_animation(&self) -> bool {
        self.animations_enabled() && self.spinner_targets().any()
    }

    /// 是否任意动画（过渡类或转菊花类）仍在进行。
    pub(super) fn has_any_active_animation(&self) -> bool {
        self.has_active_transition_animation() || self.has_active_spinner_animation()
    }

    /// 清理已完成的浮层/提示退场状态，返回是否有状态被清理（供 `prepare_frame` 与 `next_wake` 共用）。
    pub(super) fn expire_finished_leaving(&mut self, now: Instant) -> bool {
        let animations = self.animations_enabled();
        let expire_leaving =
            |at: Instant| !animations || now.duration_since(at) >= agent_panel::POPUP_OUT;
        let mut changed = false;
        if self
            .tabs_state
            .agent_panel
            .popover_leaving
            .is_some_and(|(_, _, at)| expire_leaving(at))
        {
            self.tabs_state.agent_panel.popover_leaving = None;
            changed = true;
        }
        if self
            .tabs_state
            .header_state
            .toast
            .leaving
            .as_ref()
            .is_some_and(|(_, _, _, at)| expire_leaving(*at))
        {
            self.tabs_state.header_state.toast.leaving = None;
            changed = true;
        }
        if self
            .tabs_state
            .header_state
            .toolbar_leaving
            .is_some_and(|(_, at)| expire_leaving(at))
        {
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
        let Some(mut plan) = self.plan_frame() else {
            return;
        };
        let Some(mut renderer) = self.window_host.renderer.take() else {
            return;
        };
        let resolved = self.resolve_frame_damage(&mut renderer, &mut plan);
        #[cfg(all(unix, not(target_os = "macos")))]
        if let (Some(window), Some(shadow)) = (
            self.window_host.window.as_deref(),
            self.window_host.platform_state.wayland_shadow.as_mut(),
        ) {
            let visible = !window.is_maximized() && window.fullscreen().is_none();
            shadow.sync(window, self.theme_state.palette.dark, visible);
        }
        let prev_toast_rect = self.runtime_caches.render_cache.toast_damage_rect;
        self.prepare_pane_base_layer(&mut renderer);
        // 设置浮层复用背景快照时仅做光栅层卡片裁剪，仍允许视图层更新输入法光标、滚动条与设置页命中表。
        // 设置页视图已按 `is_partial_frame()` 自带守门与命中表保留，与主窗口共用同一局部帧标记。
        self.runtime_caches.render_cache.partial_frame = resolved.is_partial;
        let t_draw = plan.t_redraw.map(|_| Instant::now());
        let drawn = renderer.draw(|frame| {
            crate::view::draw(self, frame);
        });
        let draw_us = t_draw.map_or(0, |t| t.elapsed().as_micros() as u64);
        self.runtime_caches.render_cache.partial_frame = false;
        self.finish_frame(renderer, plan, resolved, draw_us, drawn, prev_toast_rect);
    }

    /// 帧前判定：隐藏/DisplayLink 闲置/PTY 节拍推迟时返回 `None`，并提前丢弃过期局部脏区。
    fn plan_frame(&mut self) -> Option<FramePlan> {
        self.refresh_minimized();
        self.sync_renderer_visibility();
        // 任何提前返回（隐藏/DisplayLink 停摆/PTY 推迟）都应丢弃过期局部脏区，避免泄漏到下一真正绘制的帧。
        let pending_damage = std::mem::take(&mut self.runtime_caches.timers.frame_damage);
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
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.window_host.platform_state.display_link_running
            && !self.window_host.flags.dirty
            && !self.runtime_caches.timers.pty_pending_redraw
            && !self.has_active_transition_animation()
        {
            self.set_display_link_running(false);
            return None;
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
            return None;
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
            self.runtime_caches.timers.last_spinner_step = Some(
                self.runtime_caches
                    .render_cache
                    .activity
                    .spinner_step(frame_start),
            );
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
        Some(FramePlan {
            pending_damage,
            raster_damage_override,
            display_link_animation_tick,
            pty_tick,
            frame_start,
            t_redraw,
        })
    }

    /// 规划并向渲染器提交本帧的 `scroll_next_frame` / `damage_next_frame`。
    fn resolve_frame_damage(
        &mut self,
        renderer: &mut Renderer,
        plan: &mut FramePlan,
    ) -> ResolvedFrameDamage {
        let scale = renderer.scale();
        let win_size = renderer.logical_size();
        self.window_host.window_geometry.window_size = win_size;
        let window_rect = Rect::new(0.0, 0.0, win_size.0, win_size.1);
        let renderer_invalidated = renderer.is_invalidated();
        if renderer_invalidated {
            self.runtime_caches.render_cache.scroll_blit.reset_baseline();
        }
        let partial_blink = self.blink.only_redraw
            && !plan.pty_tick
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
        let has_terminal_delta = plan.pty_tick || has_pending_pty || has_pending_scroll;
        let can_try_scroll_blit = !renderer_invalidated
            && !partial_blink
            && !other_anim
            && !spinner_anim
            && !matches!(plan.pending_damage, frame_damage::FrameDamage::Full)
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
                let final_damage = match &plan.pending_damage {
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
                plan.pending_damage.mark_full();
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
                    plan.pending_damage.mark_full();
                } else if plan.pending_damage.is_none()
                    && plan.display_link_animation_tick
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
                        plan.pending_damage.add_rect(rect);
                    }
                    if spinner_anim && !self.collect_spinner_damage(&mut plan.pending_damage) {
                        plan.pending_damage.mark_full();
                    }
                }
                std::mem::replace(&mut plan.pending_damage, frame_damage::FrameDamage::None)
                    .resolve(window_rect)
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
                    let raster_rect = plan
                        .raster_damage_override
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
        ResolvedFrameDamage {
            is_partial,
            renderer_invalidated,
            has_terminal_delta,
            scrollbar_anim,
            pty_full_draw: plan.pty_tick || has_pending_pty,
            damage_metrics,
            submitted_partial_outside_body,
            scroll_blit_cursor_sync,
            win_size,
            window_rect,
            scale,
        }
    }

    /// 帧后收尾：处理 buffer 回收/跳过重试、刷新视觉差分与 `scroll_blit` 基线、同步 IME 与刷新驱动并记账。
    fn finish_frame(
        &mut self,
        mut renderer: Box<Renderer>,
        plan: FramePlan,
        resolved: ResolvedFrameDamage,
        draw_us: u64,
        drawn: bool,
        prev_toast_rect: Option<Rect>,
    ) {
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
            self.runtime_caches.timers.retry_redraw_at =
                Some(plan.frame_start + self.frame_interval());
            return;
        }
        if reclaimed == 0 {
            self.runtime_caches.render_cache.prev_frame_had_settings_outer_overlay =
                self.settings.open
                    && (self.settings_outer_overlay_active()
                        || (!self.window_host.flags.is_settings_window
                            && !crate::view::settings_backdrop_covers(
                                self,
                                resolved.window_rect,
                                resolved.scale,
                            )));
        }
        let visual_diff_primed = self.runtime_caches.render_cache.visual_diff.take_primed();
        if !resolved.is_partial {
            if resolved.pty_full_draw || resolved.renderer_invalidated {
                self.runtime_caches.render_cache.visual_diff.invalidate();
            } else if !visual_diff_primed {
                self.prime_visual_diff_after_full_frame();
            }
        }
        // 局部帧中若 Toast 文案变化导致尺寸改变，补一帧整帧同步重建 `header_hits` 与边缘像素。
        if resolved.is_partial
            && reclaimed == 0
            && self.runtime_caches.render_cache.toast_damage_rect != prev_toast_rect
        {
            self.request_redraw();
        }
        if let Some((active_cursor, active_ime_cursor)) = resolved.scroll_blit_cursor_sync {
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
            let reuse_scroll_baseline = resolved.is_partial
                && resolved.submitted_partial_outside_body
                && !resolved.has_terminal_delta
                && !sb.content_invalidated
                && sb.valid
                && (sb.scale - resolved.scale).abs() <= 1e-4
                && sb.active_tab == self.tabs_state.active
                && sb.window_size == resolved.win_size
                && sb.last_blink_visible == self.blink.visible
                && prev_toast_rect == self.runtime_caches.render_cache.toast_damage_rect
                && !resolved.scrollbar_anim
                && !self.runtime_caches.render_cache.scrollbars.has_active_animation();
            if !reuse_scroll_baseline {
                let post_snapshots = self.collect_pane_snapshots(resolved.scale);
                let sb = &mut self.runtime_caches.render_cache.scroll_blit;
                sb.scale = resolved.scale;
                sb.active_tab = self.tabs_state.active;
                sb.window_size = resolved.win_size;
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
        self.runtime_caches.render_cache.window_cache.last_draw = Some(plan.frame_start);
        self.blink.only_redraw = false;
        self.sync_ime_after_frame();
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
            && !plan.pty_tick
            && !self.has_active_transition_animation()
        {
            self.set_display_link_running(false);
        }
        if let Some(start) = plan.t_redraw {
            let redraw_us = start.elapsed().as_micros() as u64;
            let frame_interval = self.frame_interval();
            let (panes, rows) =
                self.tabs_state
                    .tabs
                    .get(self.tabs_state.active)
                    .map_or((0, 0), |tab| {
                        (tab.pane_count(), tab.panes().map(|p| p.grid_rows()).sum())
                    });
            if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
                perf.record_damage(resolved.damage_metrics.0, resolved.damage_metrics.1);
                perf.record_frame(
                    draw_us,
                    redraw_us,
                    frame_interval,
                    resolved.is_partial,
                    panes,
                    rows,
                );
            }
        }
    }

    fn sync_ime_after_frame(&mut self) {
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
    }
}
