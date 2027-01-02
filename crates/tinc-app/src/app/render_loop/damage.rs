//! 局部脏区合并、活动指示器/状态圆点脏区收集与帧间隔计算辅助函数。

use crate::app::*;

/// 持续转菊花/不确定态进度条的绘制间隔（约 30fps，与 Winc `SPIN_INTERVAL` 一致）。
pub(super) const SPINNER_FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// 纯 PTY 突发输出合并的目标节拍（约 60Hz）。
const PTY_TARGET_INTERVAL: Duration = Duration::from_micros(16_667);

impl TincApp {
    /// 分类当前可见的转菊花/不确定态进度条来源（仅窗口可见且确实展示时返回）。
    pub(super) fn spinner_targets(&self) -> activity::SpinnerTargets {
        if self.is_hidden() {
            return activity::SpinnerTargets::default();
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
                Some(ui_state::PendingConnectPopup::Header(_))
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
        activity::SpinnerTargets {
            header,
            toast,
            inline: inline_detecting,
            settings,
        }
    }

    /// 请求一次定时重绘并合并局部脏区：
    /// - 尚未标脏时以局部脏区发起绘制且保留 `scroll_blit` 基线；
    /// - 已有局部脏区时继续安全合并（若超 3 槽升级 `Full` 则同步失效 `scroll_blit`）；
    /// - 若本帧已有待绘的闪烁帧或 `Full` 脏区（如叠加在滚屏/PTY 帧上），升级为整帧并失效 `scroll_blit`，
    ///   避免丢掉任一方局部更新。
    pub(in crate::app) fn request_damage_rects(&mut self, rects: &[Rect]) {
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
                    self.runtime_caches
                        .render_cache
                        .scroll_blit
                        .invalidate_content();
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
            && !self
                .runtime_caches
                .render_cache
                .scroll_blit
                .content_invalidated)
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
                self.runtime_caches
                    .render_cache
                    .scroll_blit
                    .invalidate_content();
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
                self.runtime_caches
                    .render_cache
                    .scroll_blit
                    .invalidate_content();
                return;
            }
            self.runtime_caches.timers.frame_damage = merged;
        } else {
            self.blink.only_redraw = false;
            self.runtime_caches.timers.frame_damage.mark_full();
            self.runtime_caches.render_cache.visual_diff.clear_primed();
            self.runtime_caches
                .render_cache
                .scroll_blit
                .invalidate_content();
        }
    }

    /// 将 Agent 状态圆点呼吸动画的精确局部脏区写入 `damage`；
    /// 按键独立提交圆点矩形（超槽位预算时退化为顶栏/侧栏各自外包盒，仍避免跨区放大为整窗）；
    /// 尚未采集到任何圆点时回退为整条顶栏/侧栏。存在浮层/动画时返回 `false` 以回退整帧。
    pub(super) fn add_agent_status_damage(&self, damage: &mut frame_damage::FrameDamage) -> bool {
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

    /// 把当前可见转菊花/不确定进度条已登记的精确矩形加入 `damage`。
    ///
    /// 任一活动目标尚未被视图记录过矩形（首帧/布局刚变化）或处于阻塞浮层时返回 `false`，
    /// 调用方回退整帧重绘。
    pub(super) fn collect_spinner_damage(&self, damage: &mut frame_damage::FrameDamage) -> bool {
        if !self.animations_enabled() || self.is_hidden() || self.partial_blocked_for_scope() {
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
                Some(ui_state::PendingConnectPopup::Header(_))
            );
            let new_agent = self.runtime_caches.probes.agents_probe_started_at.is_some()
                && self.runtime_caches.probes.pending_new_agent_tab_menu.is_some();
            if connect {
                if !add_recorded(
                    activity::ActivitySlot::HeaderConnect,
                    activity::ActivityKind::Spinner,
                    damage,
                ) {
                    return false;
                }
                added = true;
            }
            if new_agent {
                if !add_recorded(
                    activity::ActivitySlot::HeaderNewAgent,
                    activity::ActivityKind::Spinner,
                    damage,
                ) {
                    return false;
                }
                added = true;
            }
        }
        if targets.inline {
            if !add_recorded(
                activity::ActivitySlot::InlineAgentDetect,
                activity::ActivityKind::Spinner,
                damage,
            ) {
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
                if !add_recorded(
                    activity::ActivitySlot::SettingsIntegrationShell,
                    activity::ActivityKind::IndeterminateBar,
                    damage,
                ) {
                    return false;
                }
                added = true;
            }
            if self.settings.agent_skill_busy {
                if !add_recorded(
                    activity::ActivitySlot::SettingsIntegrationSkill,
                    activity::ActivityKind::IndeterminateBar,
                    damage,
                ) {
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
                if !add_recorded(
                    activity::ActivitySlot::SettingsAbout,
                    activity::ActivityKind::IndeterminateBar,
                    damage,
                ) {
                    return false;
                }
                added = true;
            }
        }
        added
    }

    /// 返回用于刷新右上角 Toast / 上传进度条的局部脏区（向左预留 48px 吸收数字/速率宽度波动）。
    pub(in crate::app) fn toast_progress_damage_rect(&self) -> Option<Rect> {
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

/// 将 `scroll_blit` 的局部脏区与外部局部脏区（如顶栏圆点/转菊花）安全合并。
///
/// 若外部脏区与像素搬移区域 `scroll_area` 相交，或合并后超过 16 槽 / 60% 面积上限，则返回 `None` 退回整帧。
pub(super) fn merge_scroll_blit_with_pending_damage(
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
pub(super) fn tick_flash_map(
    map: &mut std::collections::HashMap<u16, Instant>,
    duration: Duration,
    now: Instant,
    frame_interval: Duration,
    animations: bool,
    follows_refresh: bool,
) -> (bool, bool, Option<Instant>) {
    if map.is_empty() {
        return (false, false, None);
    }
    let before = map.len();
    map.retain(|_, at| now.duration_since(*at) < duration);
    let mut redraw = map.len() != before;
    let mut needs_refresh = false;
    let mut expire = None;
    if !map.is_empty() {
        if !animations {
            expire = map.values().map(|&at| at + duration).min();
        } else if follows_refresh {
            needs_refresh = true;
        } else {
            expire = Some(now + frame_interval);
            redraw = true;
        }
    }
    (redraw, needs_refresh, expire)
}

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
pub(super) fn push_animated_dot_damage(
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
pub(super) fn scroll_redraw_deadline_for(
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
pub(super) fn scroll_redraw_deadline(
    last_draw: Option<Instant>,
    now: Instant,
    frame_interval: Duration,
) -> Option<Instant> {
    let due = last_draw? + frame_interval;
    (now < due).then_some(due)
}
