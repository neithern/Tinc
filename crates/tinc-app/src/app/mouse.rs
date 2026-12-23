//! 鼠标悬停提示、指针图标、点击/拖选/分屏拖拽与滚轮/捏合缩放处理。

use crate::i18n::tr;
use super::*;

mod scrollbar;
mod tooltip;

/// 触控板按住主修饰键调整字号时，每调整一档所需的滚动距离（逻辑像素，对齐 Winc）。
const ZOOM_WHEEL_PIXELS: f32 = 48.0;

/// 双指捏合调整字号时，每调整一档所需的相对缩放量（对齐 Winc）。
const FONT_PINCH_STEP: f32 = 0.1;

impl TincApp {
    /// 处理鼠标离开窗口。
    pub fn on_cursor_left(&mut self) {
        let had_main = self.clear_main_hover();
        let had_sb = self.update_scrollbar_hover(None);
        let had_overlay = self.confirm.as_mut().and_then(|c| c.hover.take()).is_some()
            || self.settings.hover.take().is_some()
            || self.agent_panel.hover.take().is_some()
            || self.tooltip.since.is_some();
        if had_main || had_sb || had_overlay {
            self.refresh_tooltip_target();
            self.update_cursor_icon();
            self.request_redraw();
        }
    }

    pub(super) fn update_cursor_icon(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let icon = if matches!(self.drag, Drag::Scrollbar { .. })
            || self.scrollbars.hovered.is_some()
        {
            CursorIcon::Default
        } else if let Some(confirm) = &self.confirm {
            if confirm.hover.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            }
        } else if self.settings.open {
            match self.settings.hover {
                Some(settings::Hit::Search | settings::Hit::HcPathInput) => CursorIcon::Text,
                Some(settings::Hit::Card | settings::Hit::Backdrop) | None => CursorIcon::Default,
                Some(_) => CursorIcon::Pointer,
            }
        } else if matches!(self.drag, Drag::AgentSidebar { .. }) {
            CursorIcon::ColResize
        } else if matches!(self.drag, Drag::Tab { active: true, .. }) {
            CursorIcon::Grabbing
        } else if let Some(hit) = self.agent_panel.hover {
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
        } else if self.drag == Drag::Field {
            CursorIcon::Text
        } else if matches!(
            self.hover,
            Some(HeaderHit::Toast | HeaderHit::GlobalFindCard | HeaderHit::GlobalFindBackdrop)
        ) {
            CursorIcon::Default
        } else if matches!(
            self.hover,
            Some(HeaderHit::FindBar | HeaderHit::GlobalFindField | HeaderHit::InlineAgentField)
        )
            || matches!(self.hover, Some(HeaderHit::Tab(i)) if self.is_renaming_tab(i))
        {
            CursorIcon::Text
        } else if self.hover.is_some()
            || self.hover_band.is_some()
            || self.hover_sticky
            || self.hover_link.is_some()
        {
            CursorIcon::Pointer
        } else if self.mouse.1 >= HEADER_HEIGHT && !self.in_agent_sidebar(self.mouse.0, self.mouse.1) {
            CursorIcon::Text
        } else {
            CursorIcon::Default
        };
        window.set_cursor(icon);
    }

    /// 处理鼠标移动。
    pub fn on_cursor_moved(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if let Drag::Scrollbar { target, grab } = self.drag {
            self.drag_scrollbar(target, y, grab);
            return;
        }
        if self.confirm.is_some() {
            let sb = self
                .scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::Confirm)
                .map(|s| s.target);
            let sb_changed = self.update_scrollbar_hover(sb);
            let hit = if sb.is_some() {
                None
            } else {
                self.confirm.as_ref().and_then(|c| c.hit_at(x, y))
            };
            let btn_changed = self.confirm.as_mut().is_some_and(|confirm| {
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
            if self.drag == Drag::Field {
                if let Some(field) = self.focused_field_mut() {
                    let pos = field.view.position_at_point(x, y);
                    field.set_caret(pos, true);
                }
                self.request_redraw();
                return;
            }
            let sb = self
                .scrollbars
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
        match self.drag {
            Drag::AgentSidebar {
                start_x,
                start_width,
            } => {
                let min_w = self.agent_sidebar_min_w();
                let max_w = (self.window_size.0 - 320.0).max(min_w);
                let raw = start_width + x - start_x;
                self.agent_panel.motion = None;
                if raw < min_w / 2.0 {
                    if self.agent_panel.open {
                        self.agent_panel.open = false;
                        self.agent_panel.width = start_width;
                        self.agent_panel.hover = None;
                        self.settle_focus();
                        self.sync_terminal_sizes();
                        self.mark_state_dirty();
                        self.request_redraw();
                    }
                } else {
                    let next = raw.clamp(min_w, max_w).round();
                    let changed =
                        !self.agent_panel.open || (self.agent_panel.width - next).abs() > 0.5;
                    self.agent_panel.open = true;
                    self.agent_panel.width = next;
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
                        && let Some(prev) = self.tab_rects.get(index - 1)
                        && x < prev.x + prev.w * 0.5
                    {
                        self.tabs.swap(index, index - 1);
                        if index < self.split_layouts.len() {
                            self.split_layouts.swap(index, index - 1);
                        }
                        index -= 1;
                        self.active = index;
                        self.invalidate_agent_panel_cache();
                        self.mark_state_dirty();
                    } else if index + 1 < self.tabs.len()
                        && self.is_tab_pinned(index) == self.is_tab_pinned(index + 1)
                        && let Some(next) = self.tab_rects.get(index + 1)
                        && x > next.x + next.w * 0.5
                    {
                        self.tabs.swap(index, index + 1);
                        if index + 1 < self.split_layouts.len() {
                            self.split_layouts.swap(index, index + 1);
                        }
                        index += 1;
                        self.active = index;
                        self.invalidate_agent_panel_cache();
                        self.mark_state_dirty();
                    }
                }
                self.drag = Drag::Tab {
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
                    if self.auto_scroll_at.is_none() {
                        self.auto_scroll_at = Some(Instant::now() + Duration::from_millis(40));
                    }
                } else {
                    self.auto_scroll_at = None;
                }
                if let Some(point) = self.point_at(x, y)
                    && let Some(tab) = self.tabs.get_mut(self.active)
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
                    && self.last_mouse_cell != Some(cell)
                {
                    self.last_mouse_cell = Some(cell);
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

        if self.global_find.is_none()
            && !self.sidebar_button_rect().contains(x, y)
            && self.in_agent_sidebar(x, y)
        {
            let sb = self
                .scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::AgentPanel)
                .map(|s| s.target);
            let sb_changed = self.update_scrollbar_hover(sb);
            let hit = if sb.is_some() {
                None
            } else {
                self.agent_panel.hit_at(x, y)
            };
            let had_other = self.clear_main_hover();
            if sb_changed || hit != self.agent_panel.hover || had_other {
                self.agent_panel.hover = hit;
                self.refresh_tooltip_target();
                self.update_cursor_icon();
                self.request_redraw_with(perf::RedrawCause::MouseMove);
            }
            return;
        }
        let sidebar_hover_cleared = self.agent_panel.hover.take().is_some();
        let sb = if self.global_find.is_some() {
            self.scrollbars
                .hit_at(x, y, |t| t == geometry::ScrollbarTarget::GlobalFind)
                .map(|s| s.target)
        } else {
            self.scrollbars
                .hit_at(x, y, |t| matches!(t, geometry::ScrollbarTarget::Terminal(_)))
                .map(|s| s.target)
        };
        let sb_changed = self.update_scrollbar_hover(sb);

        let hit = self
            .header_hits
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
            self.hover_link_key = None;
            None
        };
        if sidebar_hover_cleared
            || sb_changed
            || hit != self.hover
            || split != self.hover_split
            || pane != self.hover_pane
            || band != self.hover_band
            || sticky != self.hover_sticky
            || link != self.hover_link
        {
            let tip_target_changed = sidebar_hover_cleared || hit != self.hover;
            self.hover = hit;
            self.hover_split = split;
            self.hover_pane = pane;
            self.hover_band = band;
            self.hover_sticky = sticky;
            self.hover_link = link;
            if tip_target_changed {
                self.refresh_tooltip_target();
            }
            self.update_cursor_icon();
            self.request_redraw_with(perf::RedrawCause::MouseMove);
        }
        if hit.is_none()
            && split.is_none()
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.modes.has(Modes::MOUSE_MOTION))
            && let Some(cell) = self.screen_cell_at(x, y)
            && self.last_mouse_cell != Some(cell)
        {
            self.last_mouse_cell = Some(cell);
            self.report_mouse(TermButton::None, MouseAction::Motion, cell);
        }
    }

    /// 指定标签是否正处于内联重命名状态。
    pub(crate) fn is_renaming_tab(&self, i: usize) -> bool {
        self.rename
            .as_deref()
            .is_some_and(|(id, _)| self.tabs.get(i).is_some_and(|t| t.id == *id))
    }

    /// 记录本次按下并返回连击次数（1 单击 / 2 双击 / 3 三击）。
    fn next_click_count(&mut self, x: f32, y: f32) -> u8 {
        let now = Instant::now();
        let count = match self.last_click {
            Some(prev)
                if now.duration_since(prev.at) <= MULTI_CLICK
                    && (prev.x - x).hypot(prev.y - y) <= 6.0 =>
            {
                (prev.count % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some(Click { at: now, x, y, count });
        count
    }

    /// 处理对当前聚焦单行输入框的点击：单击定位光标（按住 `Shift` 扩选）、双击选词、三击全选，并支持拖动选区。
    fn click_field(&mut self, x: f32, y: f32, count: u8) {
        let shift = self.modifiers.shift_key();
        if let Some(field) = self.focused_field_mut() {
            let pos = field.view.position_at_point(x, y);
            match count {
                2 => field.select_word_at(pos),
                3 => field.select_all(),
                _ => {
                    field.set_caret(pos, shift);
                    self.drag = Drag::Field;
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
                let on_active = self.find.as_ref().is_some_and(|f| {
                    self.tabs.get(self.active).is_some_and(|t| t.id == f.tab)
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
                if let Some(find) = &mut self.find {
                    find.case_sensitive = !find.case_sensitive;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::FindWord => {
                if let Some(find) = &mut self.find {
                    find.whole_word = !find.whole_word;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::FindRegex => {
                if let Some(find) = &mut self.find {
                    find.regex = !find.regex;
                }
                self.recompute_find();
                self.request_redraw();
            }
            HeaderHit::DismissError => {
                self.dismiss_notice();
            }
            HeaderHit::ErrorAction => {
                let kind = self.error_action.as_ref().map(|a| a.kind.clone());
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
                            self.shell.open_settings(Some(settings::Page::Integration));
                        }
                        ToastActionKind::WriteClipboard(text) => {
                            if let Some(cb) = self.clipboard_mut() {
                                let _ = cb.set_text(text);
                            }
                        }
                        ToastActionKind::EnableHcBackend => {
                            self.hc_config.backend = hc::TerminalBackend::HerdrCore;
                            self.hc_config.save();
                            self.prefs.hc_guide_dismissed = true;
                            self.prefs.save();
                            self.shell.notify_config();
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
                if let Some(gf) = &mut self.global_find {
                    gf.case_sensitive = !gf.case_sensitive;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindWord => {
                if let Some(gf) = &mut self.global_find {
                    gf.whole_word = !gf.whole_word;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindRegex => {
                if let Some(gf) = &mut self.global_find {
                    gf.regex = !gf.regex;
                }
                self.recompute_global_find();
                self.request_redraw();
            }
            HeaderHit::GlobalFindRow(idx) => {
                self.jump_to_global_find_hit(idx);
            }
            HeaderHit::InlineAgentContinue => {
                self.toggle_inline_agent_continue();
            }
            HeaderHit::Tab(_)
            | HeaderHit::NewAgentTab
            | HeaderHit::ConnectMenu
            | HeaderHit::FindHistory
            | HeaderHit::FindBar
            | HeaderHit::Toast
            | HeaderHit::GlobalFindField
            | HeaderHit::GlobalFindCard
            | HeaderHit::InlineAgentCycle
            | HeaderHit::InlineAgentField
            | HeaderHit::InlineAgentCard => {}
        }
    }

    /// 处理鼠标按键，按叠层优先级依次分发给确认框、设置页、松开结算、Agent 边栏或主终端区。
    pub fn on_mouse_input(&mut self, state: ElementState, button: MouseButton) {
        let (x, y) = self.mouse;
        if state == ElementState::Released
            && button == MouseButton::Left
            && let Drag::Scrollbar { target, .. } = self.drag
        {
            self.drag = Drag::None;
            let still_hovered = self
                .scrollbars
                .hit_at(x, y, |t| t == target)
                .map(|s| s.target);
            self.scrollbars.hovered = still_hovered;
            if still_hovered != Some(target) {
                self.scrollbars
                    .set_hot(target, false, self.animations_enabled());
            }
            self.update_cursor_icon();
            self.request_redraw();
            return;
        }
        if self.confirm.is_some() {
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

        self.pending_click_move = None;
        self.dismiss_tooltip();
        let now = Instant::now();
        let count = self.next_click_count(x, y);

        if self.global_find.is_none()
            && button == MouseButton::Middle
            && let Some(&(_, HeaderHit::Tab(i) | HeaderHit::Close(i))) =
                self.header_hits.iter().find(|(r, _)| r.contains(x, y))
        {
            if !self.is_tab_pinned(i) {
                self.close_tab(i);
            }
            return;
        }

        if self.global_find.is_none()
            && !self.sidebar_button_rect().contains(x, y)
            && self.in_agent_sidebar(x, y)
        {
            if button == MouseButton::Left {
                self.on_mouse_agent_panel(x, y, count, now);
            }
            return;
        }
        if self.global_find.is_none() && self.focus == Focus::AgentPanel {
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
                self.deferred_confirm_hit = self.confirm.as_ref().and_then(|c| c.hit_at(x, y));
            }
            ElementState::Released => {
                let pressed = self.deferred_confirm_hit.take();
                let current = self.confirm.as_ref().and_then(|c| c.hit_at(x, y));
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

    pub(super) fn on_mouse_settings(
        &mut self,
        state: ElementState,
        button: MouseButton,
        x: f32,
        y: f32,
    ) {
        if state == ElementState::Released && self.drag == Drag::Field {
            self.drag = Drag::None;
            self.update_cursor_icon();
            return;
        }
        if state != ElementState::Pressed || button != MouseButton::Left {
            return;
        }
        self.dismiss_tooltip();
        if self.try_begin_scrollbar_drag(x, y, |t| t == geometry::ScrollbarTarget::Settings) {
            return;
        }
        let hit = self.settings.hit_at(x, y);
        // 鼠标点选也更新键盘导航焦点；点遮罩/卡片/关闭按钮时退出导航。
        if !hit.is_some_and(settings::is_keyboard_navigable) {
            self.settings.keyboard_hit = None;
        }
        let header_h = crate::theme::SETTINGS_HEADER;
        if self.is_settings_window
            && matches!(hit, None | Some(settings::Hit::Card))
            && y < header_h
        {
            self.cancel_shortcut_recording();
            if self.focus == Focus::SettingsSearch {
                self.set_focus(Focus::Terminal);
            } else if matches!(self.focus, Focus::SettingsHcPath | Focus::SettingsAgentArgs) {
                self.commit_active_settings_field();
                self.set_focus(Focus::Terminal);
            }
            let now = Instant::now();
            let is_double = self
                .title_click
                .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
            self.title_click = if is_double { None } else { Some(now) };
            if let Some(window) = &self.window {
                if is_double {
                    #[cfg(target_os = "macos")]
                    crate::macos::title_bar_double_click(window);
                    #[cfg(not(target_os = "macos"))]
                    window.set_maximized(!window.is_maximized());
                } else {
                    let _ = window.drag_window();
                }
            }
            self.request_redraw();
            return;
        }
        let count = self.next_click_count(x, y);
        let Some(hit) = hit else {
            self.cancel_shortcut_recording();
            return;
        };
        if settings::is_keyboard_navigable(hit) {
            self.settings.keyboard_hit = Some(hit);
        }
        if self.settings.recorder.is_some()
            && !matches!(
                hit,
                settings::Hit::RecordShortcut(_)
                    | settings::Hit::ConfirmShortcutPending
                    | settings::Hit::CancelShortcutRecord
            )
        {
            self.cancel_shortcut_recording();
        }
        let effect = settings::apply_hit(
            &mut self.settings,
            hit,
            &mut self.config,
            &mut self.hc_config,
            &mut self.prefs,
            &self.themes,
        );
        if self.focus == Focus::SettingsSearch
            && !matches!(effect, settings::HitEffect::FocusSearch)
            && (!self.settings.open || hit != settings::Hit::Search)
        {
            self.set_focus(Focus::Terminal);
        } else if self.focus == Focus::SettingsHcPath
            && !matches!(effect, settings::HitEffect::FocusHcPath)
            && (!self.settings.open || hit != settings::Hit::HcPathInput)
        {
            // 若点击了 Reset(HcPath)，hc_config 已被清空，跳过提交以免把输入框旧值写回
            if hit != settings::Hit::Reset(settings::SettingKey::HcPath) {
                self.commit_hc_path();
            }
            self.set_focus(Focus::Terminal);
        } else if self.focus == Focus::SettingsAgentArgs
            && !matches!(effect, settings::HitEffect::FocusAgentExtraArgs)
            && (!self.settings.open || hit != settings::Hit::AgentExtraArgsInput)
        {
            if hit != settings::Hit::Reset(settings::SettingKey::InlineAgentExtraArgs) {
                self.commit_agent_extra_args();
            }
            self.set_focus(Focus::Terminal);
        }
        match effect {
            settings::HitEffect::ConfigChanged => {
                self.save_config();
            }
            settings::HitEffect::HcConfigChanged => {
                self.hc_config.save();
                self.release_idle_daemon_transports();
                self.spawn_settings_probe(true, true);
                self.shell.notify_config();
                self.request_redraw();
            }
            settings::HitEffect::RefreshIntegration { force } => {
                self.spawn_settings_probe(true, force);
                self.request_redraw();
            }
            settings::HitEffect::RefreshAgents { force } => {
                self.request_installed_agents_probe(force);
                self.request_redraw();
            }
            settings::HitEffect::PrefsChanged => {
                self.apply_prefs_change(true);
            }
            settings::HitEffect::FocusSearch => {
                self.set_focus(Focus::SettingsSearch);
                self.click_field(x, y, count);
            }
            settings::HitEffect::OpenUiFontMenu => self.show_ui_font_menu(),
            settings::HitEffect::OpenTermFontMenu => self.show_term_font_menu(),
            settings::HitEffect::OpenDefaultShellMenu => self.show_default_shell_menu(),
            settings::HitEffect::OpenStartFolderMenu => self.show_start_folder_menu(),
            settings::HitEffect::FocusHcPath => {
                self.set_focus(Focus::SettingsHcPath);
                self.click_field(x, y, count);
            }
            settings::HitEffect::OpenDefaultAgentMenu => self.show_default_agent_menu(),
            settings::HitEffect::FocusAgentExtraArgs => {
                self.set_focus(Focus::SettingsAgentArgs);
                self.click_field(x, y, count);
            }
            settings::HitEffect::OpenSettingMenu(key) => self.show_setting_menu(key),
            #[cfg(target_os = "macos")]
            settings::HitEffect::ToggleDefaultTerminal => {
                let next = !self.settings.default_terminal;
                self.settings
                    .spawn_toggle_default_terminal(next, Arc::clone(&self.wake));
                self.request_redraw();
            }
            #[cfg(target_os = "macos")]
            settings::HitEffect::ToggleShellCommand => self.toggle_shell_command(),
            settings::HitEffect::InstallHerdrCore => self.install_herdr_core(),
            settings::HitEffect::PrunePtyDaemon => {
                self.settings
                    .spawn_prune_pty_daemon(Arc::clone(&self.wake));
                self.request_redraw();
            }
            settings::HitEffect::InstallAgent(kind) => {
                self.settings
                    .spawn_install_agent(kind, Arc::clone(&self.wake));
                self.request_redraw();
            }
            settings::HitEffect::CopyMcpConfig => {
                if let Some(cb) = self.clipboard_mut() {
                    let _ = cb.set_text(crate::agent::mcp_json_snippet());
                }
                self.request_redraw();
            }
            settings::HitEffect::CopyRemoteHooks => {
                if let Some(cb) = self.clipboard_mut() {
                    let _ = cb.set_text(crate::agent::remote_hooks_script());
                }
                self.request_redraw();
            }
            settings::HitEffect::CopyCommandPreview => {
                let preview = self.current_inline_agent_preview();
                if let Some(cb) = self.clipboard_mut() {
                    let _ = cb.set_text(&preview);
                }
                self.settings.command_preview_copied = true;
                self.request_redraw();
            }
            settings::HitEffect::OpenConfig => self.open_config_file(),
            settings::HitEffect::CheckUpdates => {
                if !matches!(
                    self.settings.update_state,
                    super::update::UpdateUiState::Checking
                        | super::update::UpdateUiState::Downloading { .. }
                ) {
                    self.shell.check_updates();
                }
                self.request_redraw();
            }
            settings::HitEffect::UpdateAction => {
                match self.settings.update_state.clone() {
                    super::update::UpdateUiState::Checking
                    | super::update::UpdateUiState::Downloading { .. } => {}
                    super::update::UpdateUiState::Idle
                    | super::update::UpdateUiState::UpToDate { .. }
                    | super::update::UpdateUiState::OpenedDmg { .. }
                    | super::update::UpdateUiState::Failed {
                        release_url: None,
                        ..
                    } => {
                        self.shell.check_updates();
                    }
                    super::update::UpdateUiState::Available {
                        latest,
                        release_url,
                        ..
                    } => {
                        self.trigger_install_update(latest, release_url);
                    }
                    super::update::UpdateUiState::ReadyToRelaunch { app_path, .. } => {
                        self.relaunch_updated_app(&app_path);
                    }
                    super::update::UpdateUiState::Failed {
                        release_url: Some(url),
                        ..
                    } => {
                        links::open_url(&url);
                    }
                }
                self.request_redraw();
            }
            settings::HitEffect::OpenReleaseNotes => {
                self.open_release_notes();
            }
            settings::HitEffect::StartShortcutRecord(action) => {
                self.start_shortcut_recording(action);
            }
            settings::HitEffect::ResetShortcut(action) => {
                self.reset_shortcut(action);
            }
            settings::HitEffect::ResetAllShortcuts => {
                self.reset_all_shortcuts_action();
            }
            settings::HitEffect::ConfirmShortcutPending => {
                self.confirm_shortcut_pending();
            }
            settings::HitEffect::CancelShortcutRecord => {
                self.cancel_shortcut_recording();
            }
            settings::HitEffect::ConfirmAgentAllowAll => {
                self.confirm_agent_allow_all();
            }
            settings::HitEffect::None => self.request_redraw(),
        }
    }

    fn on_mouse_released(&mut self, button: MouseButton, x: f32, y: f32) {
        self.auto_scroll_at = None;
        if button == MouseButton::Left
            && let Some(pressed) = self.deferred_header_hit.take()
        {
            let current = self
                .header_hits
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|&(_, hit)| hit);
            if current == Some(pressed) {
                self.execute_header_hit(pressed);
            }
            self.update_cursor_icon();
            return;
        }
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Select => {
                if let Some(point) = self.pending_click_move.take() {
                    let is_plain_click = self.tabs.get(self.active).is_some_and(|tab| {
                        tab.selection.as_ref().is_some_and(|sel| {
                            sel.unit == Unit::Char && sel.anchor == point && sel.head == point
                        })
                    });
                    if is_plain_click && self.move_shell_cursor_to(point) {
                        self.rect_select = None;
                        if let Some(tab) = self.tabs.get_mut(self.active) {
                            tab.selection = None;
                        }
                        self.request_redraw();
                    }
                }
                if self.config.terminal_copy_on_select == Some(true) {
                    self.copy_selection(false);
                }
            }
            Drag::TermMouse(btn) => {
                if let Some(cell) = self.screen_cell_at(x, y) {
                    self.report_mouse(btn, MouseAction::Release, cell);
                }
            }
            Drag::Tab { active: true, .. } | Drag::AgentSidebar { .. } => {
                self.request_redraw();
            }
            Drag::Tab { .. }
            | Drag::Split(_)
            | Drag::Scrollbar { .. }
            | Drag::Field
            | Drag::None => {}
        }
        self.update_cursor_icon();
    }

    fn on_mouse_agent_panel(&mut self, x: f32, y: f32, count: u8, now: Instant) {
        self.finish_rename(true);
        if self.try_begin_scrollbar_drag(x, y, |t| t == geometry::ScrollbarTarget::AgentPanel) {
            return;
        }
        match self.agent_panel.hit_at(x, y) {
            Some(agent_panel::AgentPanelHit::Resize) => {
                if count == 2 {
                    self.agent_panel.width = agent_panel::DEFAULT_SIDEBAR_WIDTH;
                    self.agent_panel.motion = None;
                    self.sync_terminal_sizes();
                    self.mark_state_dirty();
                    self.request_redraw();
                } else {
                    self.drag = Drag::AgentSidebar {
                        start_x: x,
                        start_width: self.agent_sidebar_full_w(),
                    };
                    self.update_cursor_icon();
                }
            }
            Some(agent_panel::AgentPanelHit::Close) => {
                self.cancel_agent_pick();
            }
            Some(agent_panel::AgentPanelHit::Row(pane_id))
            | Some(agent_panel::AgentPanelHit::SendTarget(pane_id)) => {
                if let Some(idx) = self
                    .ensure_agent_panel_entries()
                    .iter()
                    .position(|e| e.pane_id == pane_id)
                {
                    self.agent_panel.selected = idx;
                }
                if let Some(payload) = self.agent_panel.pending_payload.clone() {
                    self.send_payload_to_pane(pane_id, &payload);
                } else {
                    self.jump_to_pane(pane_id);
                }
            }
            Some(agent_panel::AgentPanelHit::Approve(pane_id)) => {
                let enter_only = self
                    .ensure_agent_panel_entries()
                    .iter()
                    .find(|e| e.pane_id == pane_id)
                    .is_some_and(|e| e.approve_enter_only);
                self.send_quick_reply(pane_id, if enter_only { "" } else { "y" });
            }
            Some(agent_panel::AgentPanelHit::LockPane(pane_id)) => {
                self.toggle_lock_pane(pane_id);
            }
            Some(agent_panel::AgentPanelHit::PaneCellApprove(pane_id)) => {
                let enter_only = self
                    .pane_by_id(pane_id)
                    .is_some_and(ipc_ops::heuristic_press_enter_only);
                self.send_quick_reply(pane_id, if enter_only { "" } else { "y" });
            }
            Some(agent_panel::AgentPanelHit::PaneCell(pane_id)) => {
                self.jump_to_pane(pane_id);
                self.dismiss_popover(true);
            }
            Some(agent_panel::AgentPanelHit::Popover(_)) => {}
            Some(agent_panel::AgentPanelHit::Sidebar) | None => {
                if y < HEADER_HEIGHT {
                    let is_double = self
                        .title_click
                        .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
                    self.title_click = if is_double { None } else { Some(now) };
                    if let Some(window) = &self.window {
                        if is_double {
                            #[cfg(target_os = "macos")]
                            crate::macos::title_bar_double_click(window);
                            #[cfg(not(target_os = "macos"))]
                            window.set_maximized(!window.is_maximized());
                        } else {
                            let _ = window.drag_window();
                        }
                    }
                } else if self.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else if self.focus == Focus::AgentPanel {
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                }
            }
        }
    }

    fn on_mouse_pressed(&mut self, button: MouseButton, x: f32, y: f32, count: u8, now: Instant) {
        let control_click = cfg!(target_os = "macos")
            && button == MouseButton::Left
            && self.modifiers.control_key()
            && !self.modifiers.super_key()
            && !self.modifiers.alt_key();
        if control_click {
            if self.global_find.is_some() {
                return;
            }
            self.deferred_header_hit = None;
            if y >= HEADER_HEIGHT && !self.in_agent_sidebar(x, y) {
                self.finish_rename(true);
                if self.focus == Focus::Find {
                    self.set_focus(Focus::Terminal);
                }
            }
            self.show_context_menu(x, y);
            return;
        }

        if button == MouseButton::Left {
            self.deferred_header_hit = None;
            if self.global_find.is_some()
                && self.try_begin_scrollbar_drag(x, y, |t| {
                    t == geometry::ScrollbarTarget::GlobalFind
                })
            {
                return;
            }
            if let Some(&(rect, hit)) = self.header_hits.iter().find(|(r, _)| r.contains(x, y)) {
                if self.inline_agent.active.is_some()
                    && !matches!(
                        hit,
                        HeaderHit::InlineAgentField
                            | HeaderHit::InlineAgentCycle
                            | HeaderHit::InlineAgentContinue
                            | HeaderHit::InlineAgentCard
                            | HeaderHit::Tab(_)
                    )
                {
                    self.dismiss_empty_inline_agent();
                }
                if Self::is_deferred_header_hit(hit) {
                    self.deferred_header_hit = Some(hit);
                    return;
                }
                match hit {
                    HeaderHit::Tab(i) => {
                        if self.is_renaming_tab(i) {
                            self.set_focus(Focus::Rename);
                            self.click_field(x, y, count);
                        } else {
                            self.activate_tab(i);
                            if count == 2 {
                                self.start_rename(i);
                            } else if self.tabs.len() > 1 {
                                let grab_offset = self
                                    .tab_rects
                                    .get(i)
                                    .map_or(0.0, |r| (x - r.x).clamp(0.0, r.w));
                                self.drag = Drag::Tab {
                                    index: i,
                                    origin_x: x,
                                    grab_offset,
                                    active: false,
                                };
                            }
                        }
                    }
                    HeaderHit::NewAgentTab => {
                        self.show_new_agent_tab_menu(rect);
                    }
                    HeaderHit::ConnectMenu => {
                        self.show_connect_menu(rect);
                    }
                    HeaderHit::FindHistory => {
                        let anchor = self.find_bar_rect().unwrap_or(rect);
                        self.show_search_history_menu(anchor);
                    }
                    HeaderHit::FindBar => {
                        self.set_focus(Focus::Find);
                        self.click_field(x, y, count);
                    }
                    HeaderHit::GlobalFindField => {
                        self.set_focus(Focus::GlobalFind);
                        self.click_field(x, y, count);
                    }
                    HeaderHit::InlineAgentCycle => {
                        self.show_inline_agent_menu(rect);
                    }
                    HeaderHit::InlineAgentField => {
                        self.set_focus(Focus::InlineAgent);
                        self.click_field(x, y, count);
                    }
                    _ => {}
                }
                return;
            }
            if y < HEADER_HEIGHT {
                self.finish_rename(true);
                self.dismiss_empty_inline_agent();
                let is_double = self
                    .title_click
                    .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
                self.title_click = if is_double { None } else { Some(now) };
                if let Some(window) = &self.window {
                    if is_double {
                        #[cfg(target_os = "macos")]
                        crate::macos::title_bar_double_click(window);
                        #[cfg(not(target_os = "macos"))]
                        window.set_maximized(!window.is_maximized());
                    } else {
                        let _ = window.drag_window();
                    }
                }
                return;
            }
            self.finish_rename(true);
            let clicked_other_pane = self.tabs.get(self.active).is_some_and(|tab| {
                let rects = self.pane_rects_opt(self.active, tab);
                rects
                    .iter()
                    .position(|r| r.is_some_and(|r| r.contains(x, y)))
                    .is_some_and(|at| at != tab.pane_at())
            });
            let active_pane_has_inline = self.tabs.get(self.active).is_some_and(|tab| {
                self.inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.pane_id == tab.id)
            });
            if self.focus == Focus::Find {
                self.set_focus(Focus::Terminal);
            }
            if active_pane_has_inline && !clicked_other_pane {
                if self.focus != Focus::InlineAgent
                    || self.inline_agent.is_recent_window_focus(now)
                {
                    self.restore_inline_agent_for_active_pane();
                } else {
                    self.blur_inline_agent_keep_draft();
                }
            } else if self.inline_agent.active.is_some() && !clicked_other_pane {
                self.blur_inline_agent_keep_draft();
            }
            if let Some(idx) = self.split_at(x, y) {
                if count == 2 {
                    self.reset_split(idx);
                } else {
                    self.drag = Drag::Split(idx);
                }
                self.update_cursor_icon();
                return;
            }
            let mut switched_pane = false;
            if let Some(tab) = self.tabs.get(self.active) {
                let rects = self.pane_rects_opt(self.active, tab);
                if let Some(at) = rects.iter().position(|r| r.is_some_and(|r| r.contains(x, y)))
                    && at != tab.pane_at()
                {
                    self.focus_pane(at);
                    switched_pane = true;
                }
            }
            // 点击吸顶命令行：跳回该命令开头。
            if self.sticky_at(x, y) {
                if let Some(tab) = self.tabs.get_mut(self.active)
                    && let Some(idx) = tab.sticky()
                    && let Some(block) = tab.blocks.get(idx)
                {
                    let cmd_line = block.command;
                    tab.reveal(cmd_line);
                }
                self.fetch_missing_history();
                self.request_redraw();
                return;
            }
            // 按住 ⌘ 点击 OSC 8、纯文本网址或本地文件/目录路径。
            if let Some(link) = self.link_at(x, y) {
                self.open_hovered_link(link);
                return;
            }
            // 点击右侧滚动条热区或滑块：按住变粗并开始拖动（支持多窗格）。
            if self.try_begin_scrollbar_drag(x, y, |t| {
                matches!(t, geometry::ScrollbarTarget::Terminal(_))
            }) {
                return;
            }
            if let Some(block_idx) = self.band_at(x, y) {
                if self.modifiers.shift_key() {
                    if self
                        .tabs
                        .get_mut(self.active)
                        .is_some_and(|tab| tab.select_output(block_idx))
                    {
                        self.rect_select = None;
                        self.fetch_missing_history();
                        self.request_redraw();
                    }
                } else if let Some(tab) = self.tabs.get_mut(self.active)
                    && let Some(block) = tab.blocks.get(block_idx)
                {
                    let id = block.id;
                    let folded = !tab.folded.contains(&id);
                    tab.set_folded(id, folded);
                    self.fetch_missing_history();
                    self.request_redraw();
                }
                return;
            }
            let wants_mouse = !switched_pane
                && self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| input::wants_mouse(t.modes))
                && !self.modifiers.shift_key()
                && !self.modifiers.alt_key();
            if wants_mouse && let Some(cell) = self.screen_cell_at(x, y) {
                self.last_mouse_cell = Some(cell);
                self.report_mouse(TermButton::Left, MouseAction::Press, cell);
                self.drag = Drag::TermMouse(TermButton::Left);
                return;
            }
            let alt_rect = self.modifiers.alt_key()
                && !self.modifiers.super_key()
                && !self.modifiers.control_key();
            if let Some(point) = self.point_at(x, y)
                && let Some(tab) = self.tabs.get_mut(self.active)
            {
                let tab_id = tab.id;
                if self.modifiers.shift_key()
                    && let Some(sel) = &mut tab.selection
                {
                    sel.head = point;
                    sel.unit = Unit::Char;
                    if self.rect_select != Some(tab_id) {
                        self.rect_select = None;
                    }
                } else if alt_rect && count == 1 {
                    // ⌥+拖动进入矩形/列选择；若原地松开未拖动则回退移动 Shell 光标。
                    tab.selection = Some(Selection {
                        anchor: point,
                        head: point,
                        unit: Unit::Char,
                    });
                    self.rect_select = Some(tab_id);
                    if !switched_pane {
                        self.pending_click_move = Some(point);
                    }
                } else {
                    self.rect_select = None;
                    let unit = match count {
                        2 => Unit::Word,
                        3 => Unit::Line,
                        _ => Unit::Char,
                    };
                    tab.selection = Some(Selection {
                        anchor: point,
                        head: point,
                        unit,
                    });
                    if !switched_pane
                        && self.prefs.click_to_move_cursor
                        && count == 1
                        && !self.modifiers.shift_key()
                        && !self.modifiers.alt_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.control_key()
                    {
                        self.pending_click_move = Some(point);
                    }
                }
                self.drag = Drag::Select;
                self.request_redraw();
            }
        } else if matches!(button, MouseButton::Right | MouseButton::Middle) {
            let term_btn = if button == MouseButton::Right {
                TermButton::Right
            } else {
                TermButton::Middle
            };
            let hovered_pane = self
                .pane_and_rect_at(x, y)
                .map(|(pane, _)| (pane.id, input::wants_mouse(pane.modes)));
            if let Some((pane_id, true)) = hovered_pane
                && !self.modifiers.shift_key()
                && let Some(cell) = self.screen_cell_at(x, y)
            {
                self.last_mouse_cell = Some(cell);
                self.report_mouse_to(pane_id, term_btn, MouseAction::Press, cell);
                self.drag = Drag::TermMouse(term_btn);
                return;
            }
            if button == MouseButton::Right {
                if y >= HEADER_HEIGHT && !self.in_agent_sidebar(x, y) {
                    self.finish_rename(true);
                    if self.focus == Focus::Find {
                        self.set_focus(Focus::Terminal);
                    }
                }
                if y >= HEADER_HEIGHT
                    && self.config.terminal_right_click == Some(TerminalRightClick::CopyOrPaste)
                    && !self.modifiers.alt_key()
                {
                    let has_sel = self
                        .tabs
                        .get(self.active)
                        .is_some_and(|t| self.has_selection_for(t));
                    if self.config.terminal_copy_on_select != Some(true) && has_sel {
                        self.copy_selection(true);
                    } else {
                        self.paste_clipboard();
                    }
                    return;
                }
                self.show_context_menu(x, y);
            }
        }
    }

    /// 处理触控板双指捏合手势（放大为正，累积满 [`FONT_PINCH_STEP`] 步进调整终端字号，对齐 Winc `cecad612`）。
    pub fn on_pinch(&mut self, delta: f32) {
        if self.confirm.is_some() || self.settings.open {
            self.pinch_acc = 0.0;
            return;
        }
        if self.mouse.1 < HEADER_HEIGHT || self.in_agent_sidebar(self.mouse.0, self.mouse.1) {
            self.pinch_acc = 0.0;
            return;
        }
        self.pinch_acc += delta;
        if self.pinch_acc.abs() >= FONT_PINCH_STEP {
            let up = self.pinch_acc > 0.0;
            self.pinch_acc = 0.0;
            self.dismiss_tooltip();
            self.step_terminal_font_size(up);
        }
    }

    /// 按住主修饰键（macOS 为 `⌘`，其他平台为 `Ctrl`）滚动滚轮时步进缩放终端字号（对齐 Winc `f8b3a72b`）。
    fn try_wheel_zoom(&mut self, delta: MouseScrollDelta, phase: TouchPhase) -> bool {
        let keys = self.modifiers;
        let primary = if cfg!(target_os = "macos") {
            keys.super_key() && !keys.control_key()
        } else {
            keys.control_key() && !keys.super_key()
        };
        let held = self.config.wheel_zoom != Some(false)
            && primary
            && !keys.shift_key()
            && !keys.alt_key();
        let in_terminal = self.mouse.1 >= HEADER_HEIGHT && !self.in_agent_sidebar(self.mouse.0, self.mouse.1);
        let amount = match delta {
            MouseScrollDelta::LineDelta(_, y) => {
                if !held || !in_terminal {
                    self.wheel_zoom_acc = 0.0;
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
                    self.wheel_zooming = held && in_terminal;
                    self.wheel_zoom_acc = 0.0;
                }
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    let was_zooming = self.wheel_zooming;
                    self.wheel_zooming = false;
                    self.wheel_zoom_acc = 0.0;
                    return was_zooming;
                }
                if !self.wheel_zooming {
                    return false;
                }
                if !held {
                    return true;
                }
                let scale = self.renderer.as_ref().map_or(1.0, |r| r.scale());
                pos.y as f32 / scale / ZOOM_WHEEL_PIXELS
            }
        };
        self.wheel_zoom_acc += amount;
        if self.wheel_zoom_acc.abs() >= 1.0 {
            let up = self.wheel_zoom_acc > 0.0;
            self.wheel_zoom_acc = 0.0;
            self.dismiss_tooltip();
            self.step_terminal_font_size(up);
        }
        true
    }

    /// 处理滚轮事件（设置页滚动、标签栏横向滚动、`⌘/Ctrl+滚轮` 缩放、备用屏鼠标/方向键上报或终端平滑回滚）。
    pub fn on_wheel(&mut self, delta: MouseScrollDelta, phase: TouchPhase) {
        let scale = self.renderer.as_ref().map_or(1.0, |r| r.scale());
        let wheel_dy = || match delta {
            MouseScrollDelta::LineDelta(_, y) => y * 36.0,
            MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / scale,
        };
        if let Some(confirm) = &mut self.confirm {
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
        if self.global_find.is_some() {
            self.dismiss_tooltip();
            let mut redraw = false;
            if let Some(gf) = &mut self.global_find {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y,
                    MouseScrollDelta::PixelDelta(pos) => -(pos.y as f32 / scale) / 24.0,
                };
                let max_scroll = gf.hits.len().saturating_sub(find::GLOBAL_FIND_VISIBLE_ROWS);
                if max_scroll > 0 {
                    gf.scroll_acc += dy;
                    let whole = gf.scroll_acc.trunc() as isize;
                    if whole != 0 {
                        gf.scroll_acc -= whole as f32;
                        let next =
                            (gf.scroll as isize + whole).clamp(0, max_scroll as isize) as usize;
                        if next != gf.scroll {
                            gf.scroll = next;
                            redraw = true;
                        }
                    }
                }
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    gf.scroll_acc = 0.0;
                }
            }
            if redraw {
                self.request_redraw();
            }
            return;
        }
        if self.in_agent_sidebar(self.mouse.0, self.mouse.1) {
            self.dismiss_popover(false);
            let prev = self.agent_panel.scroll;
            self.agent_panel.scroll_by(wheel_dy());
            if (self.agent_panel.scroll - prev).abs() > 0.1 {
                self.request_redraw();
            }
            return;
        }
        // 鼠标在顶栏标签区上滚轮时横向滚动标签栏。
        if self.tab_max_scroll > 0.0 && self.tab_area.contains(self.mouse.0, self.mouse.1) {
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
            self.tab_scroll = (self.tab_scroll - dx).clamp(0.0, self.tab_max_scroll);
            self.request_redraw();
            return;
        }
        if self.try_wheel_zoom(delta, phase) {
            return;
        }
        let target_id = self
            .pane_and_rect_at(self.mouse.0, self.mouse.1)
            .map(|(p, _)| p.id)
            .or_else(|| self.tabs.get(self.active).map(|t| t.id));
        let Some(target_id) = target_id else {
            return;
        };
        let wants_mouse = self
            .pane_by_id(target_id)
            .is_some_and(|t| t.ended.is_none() && input::wants_mouse(t.modes))
            && !self.modifiers.shift_key();
        // 与上游 Winc #2162 对齐：程序开启鼠标上报时每格滚轮发送 1 次上报，由程序决定滚动距离。
        let line_mult = if wants_mouse { 1.0 } else { 3.0 };
        let delta_lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * line_mult,
            MouseScrollDelta::PixelDelta(pos) => {
                pos.y as f32 / scale / self.fonts.terminal_line_height.max(1.0)
            }
        };
        if delta_lines.abs() < 1e-4 {
            return;
        }
        if wants_mouse && let Some(cell) = self.screen_cell_at(self.mouse.0, self.mouse.1) {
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
