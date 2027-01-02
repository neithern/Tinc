//! 主窗口与设置页（浮层 / 独立窗口）的局部脏区作用域与阻塞规则。

use crate::app::*;

/// 当前绘制帧所属的局部 damage 作用域，用于区分主窗口与设置页的浮层阻塞规则。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PartialScope {
    MainWindow,
    SettingsOverlay,
    SettingsWindow,
}

impl TincApp {
    pub(super) fn partial_scope(&self) -> PartialScope {
        if self.window_host.flags.is_settings_window {
            PartialScope::SettingsWindow
        } else if self.settings.open {
            PartialScope::SettingsOverlay
        } else {
            PartialScope::MainWindow
        }
    }

    /// 是否存在会跨越局部脏区边界的浮层或全局过渡动画（供各局部脏区判定共用）。
    pub(in crate::app) fn has_blocking_overlay_for_partial_damage(&self) -> bool {
        if self.settings.open
            || self.window_host.flags.is_settings_window
            || self.tabs_state.agent_panel.motion.is_some()
            || self.tabs_state.agent_panel.popover_entered.is_some()
            || self.tabs_state.agent_panel.popover_anchor.is_some()
            || self.tabs_state.agent_panel.popover_leaving.is_some()
            || self
                .tabs_state
                .agent_panel
                .session_history
                .entered_at
                .is_some()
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
    pub(in crate::app) fn partial_blocked_for_scope(&self) -> bool {
        match self.partial_scope() {
            PartialScope::MainWindow => self.has_blocking_overlay_for_partial_damage(),
            PartialScope::SettingsOverlay => !self.settings_overlay_partial_ready(),
            PartialScope::SettingsWindow => self.has_blocking_overlay_for_settings_partial_damage(),
        }
    }

    /// 设置浮层作用域的 damage 矩形是否都在卡片（含阴影外扩）范围内。
    pub(super) fn settings_overlay_rect_allowed(&self, rect: Rect) -> bool {
        let allowed = crate::view::settings_overlay_shadow_rect(self);
        let clipped = rect.intersect(allowed);
        clipped.w >= rect.w - 0.5 && clipped.h >= rect.h - 0.5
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
    pub(super) fn settings_outer_overlay_active(&self) -> bool {
        self.window_host.confirm.is_some()
            || self.window_host.confirm_leaving.is_some()
            || self.window_host.popup_menu.is_some()
            || self.tabs_state.search_state.command_palette.is_some()
            || self.tabs_state.search_state.command_palette_leaving.is_some()
            || self.tooltip_blocks_settings_damage()
    }

    /// 设置滚动时提交给渲染器的单矩形光栅范围；被浮层/动画阻塞时返回 `None`（回退整窗）。
    pub(super) fn settings_scroll_raster_rect(&self) -> Option<Rect> {
        if self.partial_blocked_for_scope() {
            return None;
        }
        crate::view::settings_scroll_raster_rect(self)
    }

    /// 设置浮层打开且底层背景快照命中时，本帧仅重绘设置卡片（含阴影外扩）的脏区。
    ///
    /// 任何可能改动卡片外像素的浮层/提示条出现，或上一帧曾绘出卡片外像素时返回 `None`，回退整窗重绘。
    pub(super) fn settings_card_only_damage_rect(&self, scale: f32) -> Option<Rect> {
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
}
