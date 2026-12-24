//! 滚动条视觉状态（淡入淡出 / 悬停加粗）与拖拽交互。

use super::*;

impl TincApp {
    /// 返回当前正在拖动的滚动条目标。
    pub(crate) fn dragged_scrollbar(&self) -> Option<geometry::ScrollbarTarget> {
        match self.pointer.drag {
            Drag::Scrollbar { target, .. } => Some(target),
            _ => None,
        }
    }

    /// 返回指定滚动条当前帧的 `(opacity, heat)`（自动隐藏 + 悬停/拖动平滑加宽与加深）。
    pub(crate) fn scrollbar_look(&self, target: geometry::ScrollbarTarget, scroll: f32) -> (f32, f32) {
        self.runtime_caches.render_cache.scrollbars
            .look(target, scroll, self.dragged_scrollbar(), self.animations_enabled())
    }

    /// 更新当前悬停的滚动条，并在进出热区时启动 150ms 平滑加宽/缩回过渡。
    pub(super) fn update_scrollbar_hover(&mut self, next: Option<geometry::ScrollbarTarget>) -> bool {
        if self.runtime_caches.render_cache.scrollbars.hovered == next {
            return false;
        }
        let prev = self.runtime_caches.render_cache.scrollbars.hovered;
        self.runtime_caches.render_cache.scrollbars.hovered = next;
        let dragged = self.dragged_scrollbar();
        let animations = self.animations_enabled();
        if let Some(old) = prev
            && dragged != Some(old)
        {
            self.runtime_caches.render_cache.scrollbars.set_hot(old, false, animations);
        }
        if let Some(new) = next {
            self.runtime_caches.render_cache.scrollbars.set_hot(new, true, animations);
        }
        true
    }

    /// 尝试在 `(x, y)` 命中指定范围的滚动条热区并启动拖动（按住变粗，点滑块保留抓取偏移，点轨道跳至中点）。
    pub(super) fn try_begin_scrollbar_drag(
        &mut self,
        x: f32,
        y: f32,
        filter: impl Fn(geometry::ScrollbarTarget) -> bool,
    ) -> bool {
        let Some(slot) = self.runtime_caches.render_cache.scrollbars.hit_at(x, y, filter) else {
            return false;
        };
        let grab = geometry::scrollbar_grab(y, slot.thumb);
        let outside_thumb = y < slot.thumb.y || y > slot.thumb.bottom();
        self.pointer.drag = Drag::Scrollbar {
            target: slot.target,
            grab,
        };
        let animations = self.animations_enabled();
        self.runtime_caches.render_cache.scrollbars.set_hot(slot.target, true, animations);
        self.update_scrollbar_hover(Some(slot.target));
        if outside_thumb {
            self.drag_scrollbar(slot.target, y, grab);
        }
        self.update_cursor_icon();
        self.request_redraw();
        true
    }

    /// 按当前拖动目标与鼠标纵坐标 `y` 更新对应滚动区域位置（仅在偏移实际变化时触发重绘与历史拉取）。
    pub(super) fn drag_scrollbar(&mut self, target: geometry::ScrollbarTarget, y: f32, grab: f32) {
        let Some(slot) = self.runtime_caches.render_cache.scrollbars.find(target) else {
            return;
        };
        let frac = geometry::scrollbar_frac_from_y(slot.track, slot.thumb.h, y, grab);
        let changed = match target {
            geometry::ScrollbarTarget::Terminal(pane_id) => {
                let moved = if let Some(pane) = self.pane_by_id_mut(pane_id) {
                    let max_scroll = pane.max_scroll();
                    if max_scroll == 0 {
                        return;
                    }
                    let prev = pane.scroll;
                    let prev_frac = pane.scroll_frac;
                    pane.scroll = ((1.0 - frac) * max_scroll as f32).round() as usize;
                    pane.scroll_frac = 0.0;
                    pane.clamp_scroll();
                    pane.scroll != prev || prev_frac.abs() > 1e-4
                } else {
                    false
                };
                if moved {
                    self.fetch_missing_history_for(pane_id);
                }
                moved
            }
            geometry::ScrollbarTarget::Settings => {
                let next = (frac * self.settings.max_scroll).clamp(0.0, self.settings.max_scroll);
                let moved = (next - self.settings.scroll).abs() > 0.1;
                self.settings.scroll = next;
                moved
            }
            geometry::ScrollbarTarget::AgentPanel => {
                let next =
                    (frac * self.tabs_state.agent_panel.max_scroll).clamp(0.0, self.tabs_state.agent_panel.max_scroll);
                let moved = (next - self.tabs_state.agent_panel.scroll).abs() > 0.1;
                self.tabs_state.agent_panel.scroll = next;
                moved
            }
            geometry::ScrollbarTarget::Confirm => self.window_host.confirm.as_mut().is_some_and(|confirm| {
                let next = (frac * confirm.detail_max_scroll).clamp(0.0, confirm.detail_max_scroll);
                let moved = (next - confirm.detail_scroll).abs() > 0.1;
                confirm.detail_scroll = next;
                moved
            }),
            geometry::ScrollbarTarget::GlobalFind => self.tabs_state.search_state.global_find.as_mut().is_some_and(|gf| {
                let next = (frac * slot.max_scroll).round() as usize;
                let moved = next != gf.scroll;
                gf.scroll = next;
                moved
            }),
            geometry::ScrollbarTarget::CommandPalette => self.tabs_state.search_state.command_palette.as_mut().is_some_and(|pal| {
                let next = (frac * slot.max_scroll).round() as usize;
                let moved = next != pal.scroll;
                pal.scroll = next;
                moved
            }),
        };
        if changed {
            self.request_redraw();
        }
    }
}
