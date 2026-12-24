//! 鼠标悬停提示、指针图标、点击/拖选/分屏拖拽与滚轮/捏合缩放处理。

use crate::i18n::tr;
use super::*;

mod mouse_settings;
mod scrollbar;
mod tooltip;

/// 根据设置页当前悬停命中项选择鼠标指针（只读行/卡片/遮罩保持默认箭头，文本输入框显示工字光标）。
pub(super) fn settings_cursor_icon(hover: Option<settings::Hit>) -> CursorIcon {
    match hover {
        Some(
            settings::Hit::Search
            | settings::Hit::HcPathInput
            | settings::Hit::AgentExtraArgsInput,
        ) => CursorIcon::Text,
        Some(settings::Hit::Card | settings::Hit::Backdrop | settings::Hit::Row(_)) | None => {
            CursorIcon::Default
        }
        Some(_) => CursorIcon::Pointer,
    }
}

/// 触控板/滚轮驱动居中浮层列表（命令面板、全局查找）按行平滑滚动，返回是否发生偏移变化。
fn step_overlay_list_scroll(
    scroll: &mut usize,
    scroll_acc: &mut f32,
    max_scroll: usize,
    delta: MouseScrollDelta,
    phase: TouchPhase,
    scale: f32,
) -> bool {
    let mut redraw = false;
    let dy = match delta {
        MouseScrollDelta::LineDelta(_, y) => -y,
        MouseScrollDelta::PixelDelta(pos) => -(pos.y as f32 / scale) / 24.0,
    };
    if max_scroll > 0 {
        *scroll_acc += dy;
        let whole = scroll_acc.trunc() as isize;
        if whole != 0 {
            *scroll_acc -= whole as f32;
            let next = (*scroll as isize + whole).clamp(0, max_scroll as isize) as usize;
            if next != *scroll {
                *scroll = next;
                redraw = true;
            }
        }
    }
    if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
        *scroll_acc = 0.0;
    }
    redraw
}

/// 触控板按住主修饰键调整字号时，每调整一档所需的滚动距离（逻辑像素，对齐 Winc）。
const ZOOM_WHEEL_PIXELS: f32 = 48.0;

/// 双指捏合调整字号时，每调整一档所需的相对缩放量（对齐 Winc）。
const FONT_PINCH_STEP: f32 = 0.1;

impl TincApp {
    /// 处理鼠标离开窗口。
    pub fn on_cursor_left(&mut self) {
        let had_main = self.clear_main_hover();
        let had_sb = self.update_scrollbar_hover(None);
        let had_overlay = self.window_host.confirm.as_mut().and_then(|c| c.hover.take()).is_some()
            || self.settings.hover.take().is_some()
            || self.tabs_state.agent_panel.hover.take().is_some()
            || self.tabs_state.header_state.hover_state.tooltip.since.is_some();
        if had_main || had_sb || had_overlay {
            self.refresh_tooltip_target();
            self.update_cursor_icon();
            self.request_redraw();
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn resize_edge_at(&self, x: f32, y: f32) -> Option<winit::window::ResizeDirection> {
        let suppress = self
            .window_host
            .window
            .as_ref()
            .is_some_and(|w| w.is_maximized() || w.fullscreen().is_some());
        if suppress {
            return None;
        }
        let (w, h) = self.window_host.window_geometry.window_size;
        crate::linux_chrome::resize_direction(w, h, 4.0, x, y)
    }

    #[cfg(not(target_os = "macos"))]
    fn window_control_at(&self, x: f32, y: f32) -> bool {
        self.tabs_state
            .header_state
            .header_hits
            .iter()
            .any(|(r, h)| matches!(h, HeaderHit::WinControl(_)) && r.contains(x, y))
    }

    #[cfg(target_os = "macos")]
    fn window_control_at(&self, _x: f32, _y: f32) -> bool {
        false
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn trigger_window_control(&mut self, control: crate::linux_chrome::WindowControl) {
        use crate::linux_chrome::WindowControl;
        match control {
            WindowControl::Menu => {
                self.toggle_app_menu();
            }
            WindowControl::Minimize => {
                if let Some(window) = &self.window_host.window {
                    window.set_minimized(true);
                }
            }
            WindowControl::Maximize => {
                if let Some(window) = &self.window_host.window {
                    window.set_maximized(!window.is_maximized());
                }
            }
            WindowControl::Close => {
                self.request_close_window();
            }
        }
    }

    /// 是否存在阻断底栏/边栏交互的模态搜索浮层（全局查找或命令面板）。
    #[inline]
    fn has_modal_search_overlay(&self) -> bool {
        self.tabs_state.search_state.global_find.is_some()
            || self.tabs_state.search_state.command_palette.is_some()
    }

    pub(super) fn update_cursor_icon(&self) {
        let Some(window) = &self.window_host.window else {
            return;
        };
        if self.window_host.popup_menu.is_some() {
            window.set_cursor(CursorIcon::Default);
            return;
        }
        #[cfg(not(target_os = "macos"))]
        if self.pointer.drag == Drag::None
            && let Some(dir) = self.resize_edge_at(
                self.pointer.input_state.mouse.0,
                self.pointer.input_state.mouse.1,
            )
        {
            window.set_cursor(crate::linux_chrome::resize_cursor(dir));
            return;
        }
        let icon = if matches!(self.pointer.drag, Drag::Scrollbar { .. })
            || self.runtime_caches.render_cache.scrollbars.hovered.is_some()
        {
            CursorIcon::Default
        } else if let Some(confirm) = &self.window_host.confirm {
            if confirm.hover.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            }
        } else if self.settings.open {
            settings_cursor_icon(self.settings.hover)
        } else if matches!(self.pointer.drag, Drag::AgentSidebar { .. }) {
            CursorIcon::ColResize
        } else if matches!(self.pointer.drag, Drag::Tab { active: true, .. }) {
            CursorIcon::Grabbing
        } else if let Some(hit) = self.tabs_state.agent_panel.hover {
            match hit {
                agent_panel::AgentPanelHit::Resize => CursorIcon::ColResize,
                agent_panel::AgentPanelHit::Sidebar | agent_panel::AgentPanelHit::Popover(_) => {
                    CursorIcon::Default
                }
                _ => CursorIcon::Pointer,
            }
        } else if let Some(idx) = self.active_split() {
            match self.split_divider_axis(idx) {
                Some(SplitAxis::Vertical) => CursorIcon::RowResize,
                _ => CursorIcon::ColResize,
            }
        } else if self.pointer.drag == Drag::Field {
            CursorIcon::Text
        } else if matches!(
            self.tabs_state.header_state.hover_state.hover,
            Some(
                HeaderHit::Toast
                    | HeaderHit::GlobalFindCard
                    | HeaderHit::GlobalFindBackdrop
                    | HeaderHit::PaletteCard
                    | HeaderHit::PaletteBackdrop
            )
        ) {
            CursorIcon::Default
        } else if matches!(
            self.tabs_state.header_state.hover_state.hover,
            Some(
                HeaderHit::FindBar
                    | HeaderHit::GlobalFindField
                    | HeaderHit::PaletteField
                    | HeaderHit::InlineAgentField
            )
        )
            || matches!(self.tabs_state.header_state.hover_state.hover, Some(HeaderHit::Tab(i)) if self.is_renaming_tab(i))
        {
            CursorIcon::Text
        } else if self.tabs_state.header_state.hover_state.hover.is_some()
            || self.tabs_state.header_state.hover_state.hover_band.is_some()
            || self.tabs_state.header_state.hover_state.hover_sticky
            || self.tabs_state.header_state.hover_state.hover_link.is_some()
        {
            CursorIcon::Pointer
        } else if self.pointer.input_state.mouse.1 >= HEADER_HEIGHT && !self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1) {
            CursorIcon::Text
        } else {
            CursorIcon::Default
        };
        window.set_cursor(icon);
    }

    /// 处理鼠标移动。
    pub fn on_cursor_moved(&mut self, x: f32, y: f32) {
        #[cfg(not(target_os = "macos"))]
        let prev_resize_edge = self.resize_edge_at(
            self.pointer.input_state.mouse.0,
            self.pointer.input_state.mouse.1,
        );
        self.pointer.input_state.mouse = (x, y);
        #[cfg(not(target_os = "macos"))]
        if self.pointer.drag == Drag::None {
            let cur_resize_edge = self.resize_edge_at(x, y);
            if cur_resize_edge != prev_resize_edge {
                self.update_cursor_icon();
            }
        }
        if self.popup_mouse_move(x, y) {
            return;
        }
        if let Drag::Scrollbar { target, grab } = self.pointer.drag {
            self.drag_scrollbar(target, y, grab);
            return;
        }
        if self.window_host.confirm.is_some() {
            let sb = self
                .runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::Confirm)
                .map(|s| s.target);
            let sb_changed = self.update_scrollbar_hover(sb);
            let hit = if sb.is_some() {
                None
            } else {
                self.window_host.confirm.as_ref().and_then(|c| c.hit_at(x, y))
            };
            let btn_changed = self.window_host.confirm.as_mut().is_some_and(|confirm| {
                if hit != confirm.hover {
                    confirm.hover = hit;
                    true
                } else {
                    false
                }
            });
            if sb_changed || btn_changed {
                self.update_cursor_icon();
                self.request_redraw();
            }
            return;
        }
        if self.settings.open {
            if self.pointer.drag == Drag::Field {
                if let Some(field) = self.focused_field_mut() {
                    let pos = field.view.position_at_point(x, y);
                    field.set_caret(pos, true);
                }
                self.request_redraw();
                return;
            }
            let sb = self
                .runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::Settings)
                .map(|s| s.target);
            let sb_changed = self.update_scrollbar_hover(sb);
            let hit = if sb.is_some() {
                None
            } else {
                self.settings.hit_at(x, y)
            };
            if sb_changed || hit != self.settings.hover {
                self.settings.hover = hit;
                self.refresh_tooltip_target();
                self.update_cursor_icon();
                self.request_redraw();
            }
            return;
        }
        match self.pointer.drag {
            Drag::AgentSidebar {
                start_x,
                start_width,
            } => {
                let min_w = self.agent_sidebar_min_w();
                let max_w = (self.window_host.window_geometry.window_size.0 - 320.0).max(min_w);
                let raw = start_width + x - start_x;
                self.tabs_state.agent_panel.motion = None;
                if raw < min_w / 2.0 {
                    if self.tabs_state.agent_panel.open {
                        self.tabs_state.agent_panel.open = false;
                        self.tabs_state.agent_panel.width = start_width;
                        self.tabs_state.agent_panel.hover = None;
                        self.settle_focus();
                        self.sync_terminal_sizes();
                        self.mark_state_dirty();
                        self.request_redraw();
                    }
                } else {
                    let next = raw.clamp(min_w, max_w).round();
                    let changed =
                        !self.tabs_state.agent_panel.open || (self.tabs_state.agent_panel.width - next).abs() > 0.5;
                    self.tabs_state.agent_panel.open = true;
                    self.tabs_state.agent_panel.width = next;
                    if changed {
                        self.sync_terminal_sizes();
                        self.mark_state_dirty();
                        self.request_redraw();
                    }
                }
                return;
            }
            Drag::Split(index) => {
                self.drag_split(index, x, y);
                return;
            }
            Drag::Scrollbar { target, grab } => {
                self.drag_scrollbar(target, y, grab);
                return;
            }
            Drag::Tab {
                mut index,
                origin_x,
                grab_offset,
                mut active,
            } => {
                if !active && (x - origin_x).abs() >= 6.0 {
                    active = true;
                    self.dismiss_tooltip();
                    self.update_cursor_icon();
                }
                if active {
                    if index > 0
                        && self.is_tab_pinned(index) == self.is_tab_pinned(index - 1)
                        && let Some(prev) = self.tabs_state.header_state.tab_rects.get(index - 1)
                        && x < prev.x + prev.w * 0.5
                    {
                        self.tabs_state.tabs.swap(index, index - 1);
                        if index < self.tabs_state.split_layouts.len() {
                            self.tabs_state.split_layouts.swap(index, index - 1);
                        }
                        index -= 1;
                        self.tabs_state.active = index;
                        self.invalidate_agent_panel_cache();
                        self.mark_state_dirty();
                    } else if index + 1 < self.tabs_state.tabs.len()
                        && self.is_tab_pinned(index) == self.is_tab_pinned(index + 1)
                        && let Some(next) = self.tabs_state.header_state.tab_rects.get(index + 1)
                        && x > next.x + next.w * 0.5
                    {
                        self.tabs_state.tabs.swap(index, index + 1);
                        if index + 1 < self.tabs_state.split_layouts.len() {
                            self.tabs_state.split_layouts.swap(index, index + 1);
                        }
                        index += 1;
                        self.tabs_state.active = index;
                        self.invalidate_agent_panel_cache();
                        self.mark_state_dirty();
                    }
                }
                self.pointer.drag = Drag::Tab {
                    index,
                    origin_x,
                    grab_offset,
                    active,
                };
                if active {
                    self.request_redraw();
                }
                return;
            }
            Drag::Select => {
                let grid = self.grid_rect_for(self.active_pane_rect());
                if y < grid.y || y > grid.bottom() {
                    if self.runtime_caches.timers.auto_scroll_at.is_none() {
                        self.runtime_caches.timers.auto_scroll_at = Some(Instant::now() + Duration::from_millis(40));
                    }
                } else {
                    self.runtime_caches.timers.auto_scroll_at = None;
                }
                if let Some(point) = self.point_at(x, y)
                    && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
                    && let Some(sel) = &mut tab.selection
                    && sel.head != point
                {
                    sel.head = point;
                    self.request_redraw_with(perf::RedrawCause::MouseMove);
                }
                return;
            }
            Drag::TermMouse(button) => {
                if let Some(cell) = self.screen_cell_at(x, y)
                    && self.pointer.last_mouse_cell != Some(cell)
                {
                    self.pointer.last_mouse_cell = Some(cell);
                    self.report_mouse(button, MouseAction::Motion, cell);
                }
                return;
            }
            Drag::Field => {
                if let Some(field) = self.focused_field_mut() {
                    let pos = field.view.position_at_point(x, y);
                    field.set_caret(pos, true);
                }
                self.request_redraw();
                return;
            }
            Drag::None => {}
        }

        if !self.has_modal_search_overlay()
            && !self.sidebar_button_rect().contains(x, y)
            && !self.window_control_at(x, y)
            && self.in_agent_sidebar(x, y)
        {
            let sb = self
                .runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::AgentPanel)
                .map(|s| s.target);
            let sb_changed = self.update_scrollbar_hover(sb);
            let hit = if sb.is_some() {
                None
            } else {
                self.tabs_state.agent_panel.hit_at(x, y)
            };
            let had_other = self.clear_main_hover();
            if sb_changed || hit != self.tabs_state.agent_panel.hover || had_other {
                self.tabs_state.agent_panel.hover = hit;
                self.refresh_tooltip_target();
                self.update_cursor_icon();
                self.request_redraw_with(perf::RedrawCause::MouseMove);
            }
            return;
        }
        let sidebar_hover_cleared = self.tabs_state.agent_panel.hover.take().is_some();
        let sb = if self.tabs_state.search_state.global_find.is_some() {
            self.runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::GlobalFind)
                .map(|s| s.target)
        } else if self.tabs_state.search_state.command_palette.is_some() {
            self.runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::CommandPalette)
                .map(|s| s.target)
        } else {
            self.runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| matches!(t, geometry::ScrollbarTarget::Terminal(_)))
                .map(|s| s.target)
        };
        let sb_changed = self.update_scrollbar_hover(sb);

        let hit = self
            .tabs_state.header_state.header_hits
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|&(_, hit)| hit);
        let split = if hit.is_none() {
            self.split_at(x, y)
        } else {
            None
        };
        let over_toast = matches!(
            hit,
            Some(
                HeaderHit::Toast
                    | HeaderHit::DismissError
                    | HeaderHit::ErrorAction
                    | HeaderHit::CancelUpload
                    | HeaderHit::GlobalFindClose
                    | HeaderHit::GlobalFindCase
                    | HeaderHit::GlobalFindWord
                    | HeaderHit::GlobalFindRegex
                    | HeaderHit::GlobalFindField
                    | HeaderHit::GlobalFindRow(_)
                    | HeaderHit::GlobalFindCard
                    | HeaderHit::GlobalFindBackdrop
                    | HeaderHit::PaletteField
                    | HeaderHit::PaletteRow(_)
                    | HeaderHit::PaletteCard
                    | HeaderHit::PaletteBackdrop
                    | HeaderHit::InlineAgentField
                    | HeaderHit::InlineAgentCycle
                    | HeaderHit::InlineAgentContinue
                    | HeaderHit::InlineAgentCard
            )
        );
        let pane = if split.is_none() && !over_toast {
            self.pane_id_at(x, y)
        } else {
            None
        };
        let sticky = hit.is_none() && split.is_none() && self.sticky_at(x, y);
        let band = if hit.is_none() && split.is_none() && !sticky {
            self.band_at(x, y)
        } else {
            None
        };
        let link = if hit.is_none() && split.is_none() && !sticky && band.is_none() {
            self.link_at_cached(x, y)
        } else {
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            None
        };
        if sidebar_hover_cleared
            || sb_changed
            || hit != self.tabs_state.header_state.hover_state.hover
            || split != self.tabs_state.header_state.hover_state.hover_split
            || pane != self.tabs_state.header_state.hover_state.hover_pane
            || band != self.tabs_state.header_state.hover_state.hover_band
            || sticky != self.tabs_state.header_state.hover_state.hover_sticky
            || link != self.tabs_state.header_state.hover_state.hover_link
        {
            let tip_target_changed = sidebar_hover_cleared || hit != self.tabs_state.header_state.hover_state.hover;
            self.tabs_state.header_state.hover_state.hover = hit;
            self.tabs_state.header_state.hover_state.hover_split = split;
            self.tabs_state.header_state.hover_state.hover_pane = pane;
            self.tabs_state.header_state.hover_state.hover_band = band;
            self.tabs_state.header_state.hover_state.hover_sticky = sticky;
            self.tabs_state.header_state.hover_state.hover_link = link;
            if tip_target_changed {
                self.refresh_tooltip_target();
            }
            self.update_cursor_icon();
            self.request_redraw_with(perf::RedrawCause::MouseMove);
        }
        if hit.is_none()
            && split.is_none()
            && self
                .tabs_state.tabs
                .get(self.tabs_state.active)
                .is_some_and(|t| t.modes.has(Modes::MOUSE_MOTION))
            && let Some(cell) = self.screen_cell_at(x, y)
            && self.pointer.last_mouse_cell != Some(cell)
        {
            self.pointer.last_mouse_cell = Some(cell);
            self.report_mouse(TermButton::None, MouseAction::Motion, cell);
        }
    }

    /// 指定标签是否正处于内联重命名状态。
    pub(crate) fn is_renaming_tab(&self, i: usize) -> bool {
        self.tabs_state.search_state.rename
            .as_deref()
            .is_some_and(|(id, _)| self.tabs_state.tabs.get(i).is_some_and(|t| t.id == *id))
    }

    /// 记录本次按下并返回连击次数（1 单击 / 2 双击 / 3 三击）。
    fn next_click_count(&mut self, x: f32, y: f32) -> u8 {
        let now = Instant::now();
        let count = match self.pointer.last_click {
            Some(prev)
                if now.duration_since(prev.at) <= MULTI_CLICK
                    && (prev.x - x).hypot(prev.y - y) <= 6.0 =>
            {
                (prev.count % 3) + 1
            }
            _ => 1,
        };
        self.pointer.last_click = Some(Click { at: now, x, y, count });
        count
    }

    /// 处理对当前聚焦单行输入框的点击：单击定位光标（按住 `Shift` 扩选）、双击选词、三击全选，并支持拖动选区。
    fn click_field(&mut self, x: f32, y: f32, count: u8) {
        let shift = self.pointer.input_state.modifiers.shift_key();
        if let Some(field) = self.focused_field_mut() {
            let pos = field.view.position_at_point(x, y);
            match count {
                2 => field.select_word_at(pos),
                3 => field.select_all(),
                _ => {
                    field.set_caret(pos, shift);
                    self.pointer.drag = Drag::Field;
                }
            }
        }
        self.reset_blink();
        self.request_redraw();
    }

    /// 判断顶栏/浮层命中项是否为一次性动作按钮（左键松开且仍在同一按钮上才触发，对齐 Winc `fac48080`）。
    fn is_deferred_header_hit(hit: HeaderHit) -> bool {
        !matches!(
            hit,
            HeaderHit::Tab(_)
                | HeaderHit::NewAgentTab
                | HeaderHit::ConnectMenu
                | HeaderHit::FindHistory
                | HeaderHit::FindBar
                | HeaderHit::Toast
                | HeaderHit::GlobalFindField
                | HeaderHit::GlobalFindCard
                | HeaderHit::PaletteField
                | HeaderHit::PaletteCard
                | HeaderHit::InlineAgentCycle
                | HeaderHit::InlineAgentField
                | HeaderHit::InlineAgentCard
        )
    }

    /// 执行顶栏/浮层一次性动作按钮。
    pub(super) fn execute_header_hit(&mut self, hit: HeaderHit) {
        match hit {
            HeaderHit::Close(i) => self.close_tab(i),
            HeaderHit::Unpin(i) => self.toggle_pin_tab(i),
            HeaderHit::New => self.new_tab(self.active_cwd()),
            HeaderHit::AgentPanel => self.toggle_agent_panel(),
            HeaderHit::BroadcastInput => self.toggle_broadcast_input(),
            HeaderHit::LockPane(id) => self.toggle_lock_pane(id),
            HeaderHit::PaneSplitRight(id) => self.split_pane_axis(id, SplitAxis::Horizontal),
            HeaderHit::PaneSplitDown(id) => self.split_pane_axis(id, SplitAxis::Vertical),
            HeaderHit::PaneZoom(id) => self.toggle_zoom_pane_by_id(id),
            HeaderHit::PaneClose(id) => self.close_pane_with_confirm(id),
            HeaderHit::Find => {
                let on_active = self.tabs_state.search_state.find.as_ref().is_some_and(|f| {
                    self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id == f.tab)
                });
                if on_active {
                    self.close_find();
                } else {
                    self.open_find();
                }
            }
            HeaderHit::Restart => self.restart_active_tab(),
            HeaderHit::FindPrev => self.step_find(true),
            HeaderHit::FindNext => self.step_find(false),
            HeaderHit::FindClose => self.close_find(),
            HeaderHit::FindCase => {
                if let Some(find) = &mut self.tabs_state.search_state.find {
                    find.case_sensitive = !find.case_sensitive;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::FindWord => {
                if let Some(find) = &mut self.tabs_state.search_state.find {
                    find.whole_word = !find.whole_word;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::FindRegex => {
                if let Some(find) = &mut self.tabs_state.search_state.find {
                    find.regex = !find.regex;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::DismissError => {
                self.dismiss_notice();
            }
            HeaderHit::ErrorAction => {
                let kind = self.tabs_state.header_state.toast.action.as_ref().map(|a| a.kind.clone());
                self.dismiss_notice();
                if let Some(kind) = kind {
                    match kind {
                        ToastActionKind::OpenUrl(url) => links::open_url(&url),
                        ToastActionKind::ShowUpdateNotes {
                            version,
                            release_url,
                            notes,
                        } => self.show_update_notes_dialog(version, release_url, notes),
                        ToastActionKind::RelaunchApp(app_path) => {
                            self.relaunch_updated_app(&app_path);
                        }
                        ToastActionKind::OpenIntegrationSettings => {
                            self.window_host.shell.open_settings(Some(settings::Page::Integration));
                        }
                        ToastActionKind::WriteClipboard(text) => {
                            if let Some(cb) = self.clipboard_mut() {
                                let _ = cb.set_text(text);
                            }
                        }
                        ToastActionKind::EnableHcBackend => {
                            self.transport_state.hc_runtime.config.backend = hc::TerminalBackend::HerdrCore;
                            self.transport_state.hc_runtime.config.save();
                            self.prefs_state.prefs.hc_guide_dismissed = true;
                            self.prefs_state.prefs.save();
                            self.notify_settings_changed();
                            self.show_notice_level(
                                NoticeLevel::Success,
                                tr(
                                    "已切换为 Herdr 后端，新开终端将支持远程与跨端接管",
                                    "Switched to Herdr for remote & cross-device terminals",
                                )
                                .to_owned(),
                            );
                        }
                    }
                }
            }
            HeaderHit::CancelUpload => {
                self.cancel_upload();
            }
            HeaderHit::GlobalFindClose | HeaderHit::GlobalFindBackdrop => {
                self.close_global_find();
            }
            HeaderHit::GlobalFindCase => {
                if let Some(gf) = &mut self.tabs_state.search_state.global_find {
                    gf.case_sensitive = !gf.case_sensitive;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindWord => {
                if let Some(gf) = &mut self.tabs_state.search_state.global_find {
                    gf.whole_word = !gf.whole_word;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindRegex => {
                if let Some(gf) = &mut self.tabs_state.search_state.global_find {
                    gf.regex = !gf.regex;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindRow(idx) => {
                self.jump_to_global_find_hit(idx);
            }
            HeaderHit::PaletteBackdrop => {
                self.close_command_palette();
            }
            HeaderHit::PaletteRow(idx) => {
                self.execute_command_palette_item(idx);
            }
            HeaderHit::InlineAgentContinue => {
                self.toggle_inline_agent_continue();
            }
            #[cfg(not(target_os = "macos"))]
            HeaderHit::WinControl(ctrl) => {
                self.trigger_window_control(ctrl);
            }
            HeaderHit::Tab(_)
            | HeaderHit::NewAgentTab
            | HeaderHit::ConnectMenu
            | HeaderHit::FindHistory
            | HeaderHit::FindBar
            | HeaderHit::Toast
            | HeaderHit::GlobalFindField
            | HeaderHit::GlobalFindCard
            | HeaderHit::PaletteField
            | HeaderHit::PaletteCard
            | HeaderHit::InlineAgentCycle
            | HeaderHit::InlineAgentField
            | HeaderHit::InlineAgentCard => {}
        }
    }

    /// 处理鼠标按键，按叠层优先级依次分发给确认框、设置页、松开结算、Agent 边栏或主终端区。
    pub fn on_mouse_input(&mut self, state: ElementState, button: MouseButton) {
        let (x, y) = self.pointer.input_state.mouse;
        if state == ElementState::Released
            && button == MouseButton::Left
            && let Drag::Scrollbar { target, .. } = self.pointer.drag
        {
            self.pointer.drag = Drag::None;
            let still_hovered = self
                .runtime_caches.render_cache.scrollbars
                .hit_at(x, y, |t| t == target)
                .map(|s| s.target);
            self.runtime_caches.render_cache.scrollbars.hovered = still_hovered;
            if still_hovered != Some(target) {
                self.runtime_caches.render_cache.scrollbars
                    .set_hot(target, false, self.animations_enabled());
            }
            self.update_cursor_icon();
            self.request_redraw();
            return;
        }
        if self.window_host.popup_menu.is_some() {
            match state {
                ElementState::Pressed => {
                    if self.popup_mouse_down(button, x, y) {
                        return;
                    }
                }
                ElementState::Released => {
                    if self.popup_mouse_up(button, x, y) {
                        return;
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        if state == ElementState::Pressed
            && button == MouseButton::Left
            && let Some(dir) = self.resize_edge_at(x, y)
        {
            if let Some(window) = &self.window_host.window {
                let _ = window.drag_resize_window(dir);
            }
            return;
        }
        if self.window_host.confirm.is_some() {
            self.on_mouse_confirm(state, button, x, y);
            return;
        }
        if self.settings.open {
            self.on_mouse_settings(state, button, x, y);
            return;
        }
        if state == ElementState::Released {
            self.on_mouse_released(button, x, y);
            return;
        }

        self.pointer.pending_click_move = None;
        self.dismiss_tooltip();
        let now = Instant::now();
        let count = self.next_click_count(x, y);

        if !self.has_modal_search_overlay()
            && button == MouseButton::Middle
            && let Some(&(_, HeaderHit::Tab(i) | HeaderHit::Close(i))) =
                self.tabs_state.header_state.header_hits.iter().find(|(r, _)| r.contains(x, y))
        {
            if !self.is_tab_pinned(i) {
                self.close_tab(i);
            }
            return;
        }

        if !self.has_modal_search_overlay()
            && !self.sidebar_button_rect().contains(x, y)
            && !self.window_control_at(x, y)
            && self.in_agent_sidebar(x, y)
        {
            if button == MouseButton::Left {
                self.on_mouse_agent_panel(x, y, count, now);
            }
            return;
        }
        if !self.has_modal_search_overlay() && self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }

        self.on_mouse_pressed(button, x, y, count, now);
    }

    fn on_mouse_confirm(&mut self, state: ElementState, button: MouseButton, x: f32, y: f32) {
        if button != MouseButton::Left {
            return;
        }
        match state {
            ElementState::Pressed => {
                if self.try_begin_scrollbar_drag(x, y, |t| t == geometry::ScrollbarTarget::Confirm)
                {
                    return;
                }
                self.pointer.deferred_confirm_hit = self.window_host.confirm.as_ref().and_then(|c| c.hit_at(x, y));
            }
            ElementState::Released => {
                let pressed = self.pointer.deferred_confirm_hit.take();
                let current = self.window_host.confirm.as_ref().and_then(|c| c.hit_at(x, y));
                if pressed.is_some() && pressed == current {
                    match pressed {
                        Some(ConfirmHit::Confirm) => self.accept_confirm(),
                        Some(ConfirmHit::Cancel) => self.dismiss_confirm(),
                        None => {}
                    }
                }
            }
        }
    }

    /// 处理触控板双指捏合手势（放大为正，累积满 [`FONT_PINCH_STEP`] 步进调整终端字号，对齐 Winc `cecad612`）。
    pub fn on_pinch(&mut self, delta: f32) {
        if self.window_host.confirm.is_some() || self.settings.open {
            self.pointer.pinch_acc = 0.0;
            return;
        }
        if self.pointer.input_state.mouse.1 < HEADER_HEIGHT || self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1) {
            self.pointer.pinch_acc = 0.0;
            return;
        }
        self.pointer.pinch_acc += delta;
        if self.pointer.pinch_acc.abs() >= FONT_PINCH_STEP {
            let up = self.pointer.pinch_acc > 0.0;
            self.pointer.pinch_acc = 0.0;
            self.dismiss_tooltip();
            self.step_terminal_font_size(up);
        }
    }

    /// 按住主修饰键（macOS 为 `⌘`，其他平台为 `Ctrl`）滚动滚轮时步进缩放终端字号（对齐 Winc `f8b3a72b`）。
    fn try_wheel_zoom(&mut self, delta: MouseScrollDelta, phase: TouchPhase) -> bool {
        let keys = self.pointer.input_state.modifiers;
        let primary = if cfg!(target_os = "macos") {
            keys.super_key() && !keys.control_key()
        } else {
            keys.control_key() && !keys.super_key()
        };
        let held = self.config.wheel_zoom != Some(false)
            && primary
            && !keys.shift_key()
            && !keys.alt_key();
        let in_terminal = self.pointer.input_state.mouse.1 >= HEADER_HEIGHT && !self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1);
        let amount = match delta {
            MouseScrollDelta::LineDelta(_, y) => {
                if !held || !in_terminal {
                    self.pointer.wheel_zoom_acc = 0.0;
                    return false;
                }
                if cfg!(target_os = "macos") {
                    y.signum()
                } else {
                    y
                }
            }
            MouseScrollDelta::PixelDelta(pos) => {
                if matches!(phase, TouchPhase::Started) {
                    self.pointer.wheel_zooming = held && in_terminal;
                    self.pointer.wheel_zoom_acc = 0.0;
                }
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    let was_zooming = self.pointer.wheel_zooming;
                    self.pointer.wheel_zooming = false;
                    self.pointer.wheel_zoom_acc = 0.0;
                    return was_zooming;
                }
                if !self.pointer.wheel_zooming {
                    return false;
                }
                if !held {
                    return true;
                }
                let scale = self.window_host.renderer.as_ref().map_or(1.0, |r| r.scale());
                pos.y as f32 / scale / ZOOM_WHEEL_PIXELS
            }
        };
        self.pointer.wheel_zoom_acc += amount;
        if self.pointer.wheel_zoom_acc.abs() >= 1.0 {
            let up = self.pointer.wheel_zoom_acc > 0.0;
            self.pointer.wheel_zoom_acc = 0.0;
            self.dismiss_tooltip();
            self.step_terminal_font_size(up);
        }
        true
    }

    /// 处理滚轮事件（设置页滚动、标签栏横向滚动、`⌘/Ctrl+滚轮` 缩放、备用屏鼠标/方向键上报或终端平滑回滚）。
    pub fn on_wheel(&mut self, delta: MouseScrollDelta, phase: TouchPhase) {
        let scale = self.window_host.renderer.as_ref().map_or(1.0, |r| r.scale());
        let wheel_dy = || match delta {
            MouseScrollDelta::LineDelta(_, y) => y * 36.0,
            MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / scale,
        };
        if self.popup_wheel(wheel_dy()) {
            return;
        }
        if let Some(confirm) = &mut self.window_host.confirm {
            if confirm.scroll_detail(-wheel_dy()) {
                self.request_redraw();
            }
            return;
        }
        if self.settings.open {
            self.dismiss_tooltip();
            let prev = self.settings.scroll;
            self.settings.scroll_by(wheel_dy());
            if (self.settings.scroll - prev).abs() > 0.1 {
                self.request_redraw();
            }
            return;
        }
        if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
            let max_scroll = pal.results.len().saturating_sub(palette::PALETTE_VISIBLE_ROWS);
            let redraw = step_overlay_list_scroll(
                &mut pal.scroll,
                &mut pal.scroll_acc,
                max_scroll,
                delta,
                phase,
                scale,
            );
            self.dismiss_tooltip();
            if redraw {
                self.request_redraw();
            }
            return;
        }
        if let Some(gf) = &mut self.tabs_state.search_state.global_find {
            let max_scroll = gf.hits.len().saturating_sub(find::GLOBAL_FIND_VISIBLE_ROWS);
            let redraw = step_overlay_list_scroll(
                &mut gf.scroll,
                &mut gf.scroll_acc,
                max_scroll,
                delta,
                phase,
                scale,
            );
            self.dismiss_tooltip();
            if redraw {
                self.request_redraw();
            }
            return;
        }
        if self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1) {
            self.dismiss_popover(false);
            let prev = self.tabs_state.agent_panel.scroll;
            self.tabs_state.agent_panel.scroll_by(wheel_dy());
            if (self.tabs_state.agent_panel.scroll - prev).abs() > 0.1 {
                self.request_redraw();
            }
            return;
        }
        // 鼠标在顶栏标签区上滚轮时横向滚动标签栏。
        if self.tabs_state.header_state.tab_max_scroll > 0.0 && self.tabs_state.header_state.tab_area.contains(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1) {
            let dx = match delta {
                MouseScrollDelta::LineDelta(x, y) => {
                    if x.abs() > y.abs() {
                        x * 36.0
                    } else {
                        y * 36.0
                    }
                }
                MouseScrollDelta::PixelDelta(pos) => {
                    if pos.x.abs() > pos.y.abs() {
                        pos.x as f32 / scale
                    } else {
                        pos.y as f32 / scale
                    }
                }
            };
            self.tabs_state.header_state.tab_scroll = (self.tabs_state.header_state.tab_scroll - dx).clamp(0.0, self.tabs_state.header_state.tab_max_scroll);
            self.request_redraw();
            return;
        }
        if self.try_wheel_zoom(delta, phase) {
            return;
        }
        let target_id = self
            .pane_and_rect_at(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1)
            .map(|(p, _)| p.id)
            .or_else(|| self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id));
        let Some(target_id) = target_id else {
            return;
        };
        let wants_mouse = self
            .pane_by_id(target_id)
            .is_some_and(|t| t.ended.is_none() && input::wants_mouse(t.modes))
            && !self.pointer.input_state.modifiers.shift_key();
        // 与上游 Winc #2162 对齐：程序开启鼠标上报时每格滚轮发送 1 次上报，由程序决定滚动距离。
        let line_mult = if wants_mouse { 1.0 } else { 3.0 };
        let delta_lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * line_mult,
            MouseScrollDelta::PixelDelta(pos) => {
                pos.y as f32 / scale / self.theme_state.fonts.terminal_line_height.max(1.0)
            }
        };
        if delta_lines.abs() < 1e-4 {
            return;
        }
        if wants_mouse && let Some(cell) = self.screen_cell_at(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1) {
            let steps = if let Some(tab) = self.pane_by_id_mut(target_id) {
                tab.scroll_rest += delta_lines;
                let whole = tab.scroll_rest.trunc() as isize;
                tab.scroll_rest -= whole as f32;
                whole
            } else {
                0
            };
            if steps != 0 {
                let btn = if steps > 0 {
                    TermButton::WheelUp
                } else {
                    TermButton::WheelDown
                };
                for _ in 0..steps.unsigned_abs().min(5) {
                    self.report_mouse_to(target_id, btn, MouseAction::Press, cell);
                }
            }
            return;
        }
        // 备用屏开启 ALT_SCROLL 时（如 less/man/git diff），把滚轮转成 Up/Down 方向键。
        let alt_scroll = self.pane_by_id(target_id).is_some_and(|t| {
            t.ended.is_none() && t.modes.has(Modes::ALT_SCREEN) && t.modes.has(Modes::ALT_SCROLL)
        });
        if alt_scroll {
            let (steps, modes, keyboard) = if let Some(tab) = self.pane_by_id_mut(target_id) {
                tab.scroll_rest += delta_lines;
                let whole = tab.scroll_rest.trunc() as isize;
                tab.scroll_rest -= whole as f32;
                (whole, tab.modes, tab.keyboard)
            } else {
                return;
            };
            if steps != 0 {
                let key = if steps > 0 {
                    TermKey::Up
                } else {
                    TermKey::Down
                };
                let mut bytes = Vec::new();
                for _ in 0..steps.unsigned_abs().min(8) {
                    input::encode(key, Mods::default(), modes, keyboard, &mut bytes);
                }
                self.send_bytes_to_pane(target_id, bytes);
                self.request_redraw_with(perf::RedrawCause::Input);
            }
            return;
        }
        let scrolled = if let Some(tab) = self.pane_by_id_mut(target_id) {
            let (pos, _) = tab.scroll_position();
            tab.set_scroll_position(pos + f64::from(delta_lines));
            let (next, _) = tab.scroll_position();
            (next - pos).abs() > 1e-4
        } else {
            false
        };
        if scrolled {
            self.fetch_missing_history_for(target_id);
            self.request_redraw_with(perf::RedrawCause::Wheel);
        }
    }

}
