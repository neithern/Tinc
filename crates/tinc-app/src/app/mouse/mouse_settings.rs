//! 设置浮层内的鼠标事件处理；从 `mouse.rs` 拆出以缩小单文件规模。

use super::*;

impl TincApp {

    pub(in crate::app) fn on_mouse_settings(
        &mut self,
        state: ElementState,
        button: MouseButton,
        x: f32,
        y: f32,
    ) {
        if state == ElementState::Released && self.pointer.drag == Drag::Field {
            self.pointer.drag = Drag::None;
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
        #[cfg(not(target_os = "macos"))]
        if let Some(settings::Hit::WinControl(control)) = hit {
            self.trigger_window_control(control);
            return;
        }
        let header_h = crate::theme::SETTINGS_HEADER;
        if self.window_host.flags.is_settings_window
            && matches!(hit, None | Some(settings::Hit::Card))
            && y < header_h
        {
            self.cancel_shortcut_recording();
            if matches!(
                self.focus,
                Focus::SettingsSearch
                    | Focus::SettingsCustomAgentName
                    | Focus::SettingsCustomAgentCommand
            ) {
                self.set_focus(Focus::Terminal);
            } else if matches!(self.focus, Focus::SettingsHcPath | Focus::SettingsAgentArgs) {
                self.commit_active_settings_field();
                self.set_focus(Focus::Terminal);
            }
            let now = Instant::now();
            let is_double = self
                .pointer.title_click
                .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
            self.pointer.title_click = if is_double { None } else { Some(now) };
            if let Some(window) = &self.window_host.window {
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
        self.apply_settings_hit_effect(hit, Some((x, y, count)));
    }

    /// 将设置页命中项应用到状态并分发其效果。
    /// - `pointer_click = Some((x, y, count))`：鼠标左键点击，保留原有文本域定位/双击语义；
    /// - `pointer_click = None`：键盘激活，只聚焦文本域并把光标移到末尾，不写
    ///   `pointer.drag` / 点击计数，避免后续普通鼠标移动被当成拖选。
    pub(in crate::app) fn apply_settings_hit_effect(
        &mut self,
        hit: settings::Hit,
        pointer_click: Option<(f32, f32, u8)>,
    ) {
        let effect = settings::apply_hit(
            &mut self.settings,
            hit,
            &mut self.config,
            &mut self.transport_state.hc_runtime.config,
            &mut self.prefs_state.prefs,
            &self.theme_state.themes,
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
        } else if matches!(
            self.focus,
            Focus::SettingsCustomAgentName | Focus::SettingsCustomAgentCommand
        ) && !matches!(
            effect,
            settings::HitEffect::FocusCustomAgentName
                | settings::HitEffect::FocusCustomAgentCommand
        ) {
            self.set_focus(Focus::Terminal);
        }
        match effect {
            settings::HitEffect::ConfigChanged => {
                self.save_config();
            }
            settings::HitEffect::HcConfigChanged => {
                self.transport_state.hc_runtime.config.save();
                self.release_idle_daemon_transports();
                self.spawn_settings_probe(true, true);
                self.notify_settings_changed();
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
                self.focus_settings_text_field(Focus::SettingsSearch, pointer_click);
            }
            settings::HitEffect::OpenUiFontMenu => self.show_ui_font_menu(),
            settings::HitEffect::OpenTermFontMenu => self.show_term_font_menu(),
            settings::HitEffect::OpenDefaultShellMenu => self.show_default_shell_menu(),
            settings::HitEffect::OpenStartFolderMenu => self.show_start_folder_menu(),
            settings::HitEffect::FocusHcPath => {
                self.focus_settings_text_field(Focus::SettingsHcPath, pointer_click);
            }
            settings::HitEffect::OpenDefaultAgentMenu => self.show_default_agent_menu(),
            settings::HitEffect::FocusAgentExtraArgs => {
                self.focus_settings_text_field(Focus::SettingsAgentArgs, pointer_click);
            }
            settings::HitEffect::FocusCustomAgentName => {
                self.focus_settings_text_field(Focus::SettingsCustomAgentName, pointer_click);
            }
            settings::HitEffect::FocusCustomAgentCommand => {
                self.focus_settings_text_field(Focus::SettingsCustomAgentCommand, pointer_click);
            }
            settings::HitEffect::ProbeCustomAgent => {
                let name = self.settings.custom_agent_form.name.text().trim().to_owned();
                let command = self
                    .settings
                    .custom_agent_form
                    .command
                    .text()
                    .trim()
                    .to_owned();
                self.settings.spawn_probe_custom_agent(
                    name,
                    command,
                    Arc::clone(&self.window_host.wake),
                );
                self.request_redraw();
            }
            settings::HitEffect::OpenSettingMenu(key) => self.show_setting_menu(key),
            #[cfg(target_os = "macos")]
            settings::HitEffect::ToggleDefaultTerminal => {
                let next = !self.settings.default_terminal;
                self.settings
                    .spawn_toggle_default_terminal(next, Arc::clone(&self.window_host.wake));
                self.request_redraw();
            }
            #[cfg(target_os = "macos")]
            settings::HitEffect::ToggleShellCommand => self.toggle_shell_command(),
            settings::HitEffect::InstallHerdrCore => self.install_herdr_core(),
            settings::HitEffect::PrunePtyDaemon => {
                self.settings
                    .spawn_prune_pty_daemon(Arc::clone(&self.window_host.wake));
                self.request_redraw();
            }
            settings::HitEffect::InstallAgent(kind) => {
                self.settings
                    .spawn_install_agent(kind, Arc::clone(&self.window_host.wake));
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
                    self.window_host.shell.check_updates();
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
                        self.window_host.shell.check_updates();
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

    /// 聚焦设置页文本输入框：鼠标点击沿用 `click_field` 的定位/选词语义；
    /// 键盘激活不伪造鼠标拖选，只把光标移到末尾并重置闪烁。
    pub(in crate::app) fn focus_settings_text_field(
        &mut self,
        focus: Focus,
        pointer_click: Option<(f32, f32, u8)>,
    ) {
        self.set_focus(focus);
        if let Some((x, y, count)) = pointer_click {
            self.click_field(x, y, count);
        } else {
            if let Some(field) = self.focused_field_mut() {
                field.move_to_edge(true, false);
            }
            self.reset_blink();
        }
    }

    pub(super) fn on_mouse_released(&mut self, button: MouseButton, x: f32, y: f32) {
        self.runtime_caches.timers.auto_scroll_at = None;
        if button == MouseButton::Left
            && let Some(pressed) = self.pointer.deferred_header_hit.take()
        {
            let current = self
                .tabs_state.header_state.header_hits
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|&(_, hit)| hit);
            if current == Some(pressed) {
                self.execute_header_hit(pressed);
            }
            self.update_cursor_icon();
            return;
        }
        match std::mem::replace(&mut self.pointer.drag, Drag::None) {
            Drag::Select => {
                if let Some(point) = self.pointer.pending_click_move.take() {
                    let is_plain_click = self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|tab| {
                        tab.selection.as_ref().is_some_and(|sel| {
                            sel.unit == Unit::Char && sel.anchor == point && sel.head == point
                        })
                    });
                    if is_plain_click && self.move_shell_cursor_to(point) {
                        self.pointer.rect_select = None;
                        if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                            tab.selection = None;
                        }
                        self.request_redraw();
                    }
                }
                if self.config.terminal_copy_on_select == Some(true) {
                    self.copy_selection(false);
                }
                #[cfg(target_os = "linux")]
                self.sync_primary_selection();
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

    pub(super) fn on_mouse_agent_panel(&mut self, x: f32, y: f32, count: u8, now: Instant) {
        self.finish_rename(true);
        if self.try_begin_scrollbar_drag(x, y, |t| t == geometry::ScrollbarTarget::AgentPanel) {
            return;
        }
        match self.tabs_state.agent_panel.hit_at(x, y) {
            Some(agent_panel::AgentPanelHit::Resize) => {
                if count == 2 {
                    self.tabs_state.agent_panel.width = agent_panel::DEFAULT_SIDEBAR_WIDTH;
                    self.tabs_state.agent_panel.motion = None;
                    self.sync_terminal_sizes();
                    self.mark_state_dirty();
                    self.request_redraw();
                } else {
                    self.pointer.drag = Drag::AgentSidebar {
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
                    self.tabs_state.agent_panel.selected = idx;
                }
                if let Some(payload) = self.tabs_state.agent_panel.pending_payload.clone() {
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
                        .pointer.title_click
                        .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
                    self.pointer.title_click = if is_double { None } else { Some(now) };
                    if let Some(window) = &self.window_host.window {
                        if is_double {
                            #[cfg(target_os = "macos")]
                            crate::macos::title_bar_double_click(window);
                            #[cfg(not(target_os = "macos"))]
                            window.set_maximized(!window.is_maximized());
                        } else {
                            let _ = window.drag_window();
                        }
                    }
                } else if self.tabs_state.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else if self.focus == Focus::AgentPanel {
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                }
            }
        }
    }

    pub(super) fn on_mouse_pressed(&mut self, button: MouseButton, x: f32, y: f32, count: u8, now: Instant) {
        let control_click = cfg!(target_os = "macos")
            && button == MouseButton::Left
            && self.pointer.input_state.modifiers.control_key()
            && !self.pointer.input_state.modifiers.super_key()
            && !self.pointer.input_state.modifiers.alt_key();
        if control_click {
            if self.tabs_state.search_state.command_palette.is_some() {
                return;
            }
            self.pointer.deferred_header_hit = None;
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
            self.pointer.deferred_header_hit = None;
            if self.tabs_state.search_state.command_palette.is_some()
                && self.try_begin_scrollbar_drag(x, y, |t| {
                    t == geometry::ScrollbarTarget::CommandPalette
                })
            {
                return;
            }
            if let Some(&(rect, hit)) = self.tabs_state.header_state.header_hits.iter().find(|(r, _)| r.contains(x, y)) {
                if self.tabs_state.agent_panel.inline_agent.active.is_some()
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
                    self.pointer.deferred_header_hit = Some(hit);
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
                            } else if self.tabs_state.tabs.len() > 1 {
                                let grab_offset = self
                                    .tabs_state.header_state.tab_rects
                                    .get(i)
                                    .map_or(0.0, |r| (x - r.x).clamp(0.0, r.w));
                                self.pointer.drag = Drag::Tab {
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
                    HeaderHit::PaletteField => {
                        self.set_focus(Focus::CommandPalette);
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
                    .pointer.title_click
                    .is_some_and(|at| now.duration_since(at) <= MULTI_CLICK);
                self.pointer.title_click = if is_double { None } else { Some(now) };
                if let Some(window) = &self.window_host.window {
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
            let clicked_other_pane = self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|tab| {
                let rects = self.pane_rects_opt(self.tabs_state.active, tab);
                rects
                    .iter()
                    .position(|r| r.is_some_and(|r| r.contains(x, y)))
                    .is_some_and(|at| at != tab.pane_at())
            });
            let active_pane_has_inline = self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|tab| {
                self.tabs_state.agent_panel.inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.pane_id == tab.id)
            });
            if self.focus == Focus::Find {
                self.set_focus(Focus::Terminal);
            }
            if active_pane_has_inline && !clicked_other_pane {
                if self.focus != Focus::InlineAgent
                    || self.tabs_state.agent_panel.inline_agent.is_recent_window_focus(now)
                {
                    self.restore_inline_agent_for_active_pane();
                } else {
                    self.blur_inline_agent_keep_draft();
                }
            } else if self.tabs_state.agent_panel.inline_agent.active.is_some() && !clicked_other_pane {
                self.blur_inline_agent_keep_draft();
            }
            if let Some(idx) = self.split_at(x, y) {
                if count == 2 {
                    self.reset_split(idx);
                } else {
                    self.pointer.drag = Drag::Split(idx);
                }
                self.update_cursor_icon();
                return;
            }
            let mut switched_pane = false;
            if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
                let rects = self.pane_rects_opt(self.tabs_state.active, tab);
                if let Some(at) = rects.iter().position(|r| r.is_some_and(|r| r.contains(x, y)))
                    && at != tab.pane_at()
                {
                    self.focus_pane(at);
                    switched_pane = true;
                }
            }
            // 点击吸顶命令行：跳回该命令开头。
            if self.sticky_at(x, y) {
                if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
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
                if self.pointer.input_state.modifiers.shift_key() {
                    if self
                        .tabs_state.tabs
                        .get_mut(self.tabs_state.active)
                        .is_some_and(|tab| tab.select_output(block_idx))
                    {
                        self.pointer.rect_select = None;
                        self.fetch_missing_history();
                        self.request_redraw();
                    }
                } else if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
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
                    .tabs_state.tabs
                    .get(self.tabs_state.active)
                    .is_some_and(|t| input::wants_mouse(t.modes))
                && !self.pointer.input_state.modifiers.shift_key()
                && !self.pointer.input_state.modifiers.alt_key();
            if wants_mouse && let Some(cell) = self.screen_cell_at(x, y) {
                self.pointer.last_mouse_cell = Some(cell);
                self.report_mouse(TermButton::Left, MouseAction::Press, cell);
                self.pointer.drag = Drag::TermMouse(TermButton::Left);
                return;
            }
            let alt_rect = self.pointer.input_state.modifiers.alt_key()
                && !self.pointer.input_state.modifiers.super_key()
                && !self.pointer.input_state.modifiers.control_key();
            if let Some(point) = self.point_at(x, y)
                && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
            {
                let tab_id = tab.id;
                if self.pointer.input_state.modifiers.shift_key()
                    && let Some(sel) = &mut tab.selection
                {
                    sel.head = point;
                    sel.unit = Unit::Char;
                    if self.pointer.rect_select != Some(tab_id) {
                        self.pointer.rect_select = None;
                    }
                } else if alt_rect && count == 1 {
                    // ⌥+拖动进入矩形/列选择；若原地松开未拖动则回退移动 Shell 光标。
                    tab.selection = Some(Selection {
                        anchor: point,
                        head: point,
                        unit: Unit::Char,
                    });
                    self.pointer.rect_select = Some(tab_id);
                    if !switched_pane {
                        self.pointer.pending_click_move = Some(point);
                    }
                } else {
                    self.pointer.rect_select = None;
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
                        && self.prefs_state.prefs.click_to_move_cursor
                        && count == 1
                        && !self.pointer.input_state.modifiers.shift_key()
                        && !self.pointer.input_state.modifiers.alt_key()
                        && !self.pointer.input_state.modifiers.super_key()
                        && !self.pointer.input_state.modifiers.control_key()
                    {
                        self.pointer.pending_click_move = Some(point);
                    }
                }
                self.pointer.drag = Drag::Select;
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
                && !self.pointer.input_state.modifiers.shift_key()
                && let Some(cell) = self.screen_cell_at(x, y)
            {
                self.pointer.last_mouse_cell = Some(cell);
                self.report_mouse_to(pane_id, term_btn, MouseAction::Press, cell);
                self.pointer.drag = Drag::TermMouse(term_btn);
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
                    && !self.pointer.input_state.modifiers.alt_key()
                {
                    let has_sel = self
                        .tabs_state.tabs
                        .get(self.tabs_state.active)
                        .is_some_and(|t| self.has_selection_for(t));
                    if self.config.terminal_copy_on_select != Some(true) && has_sel {
                        self.copy_selection(true);
                    } else {
                        self.paste_clipboard();
                    }
                    return;
                }
                self.show_context_menu(x, y);
            } else if button == MouseButton::Middle && y >= HEADER_HEIGHT {
                #[cfg(target_os = "linux")]
                {
                    if !self.in_agent_sidebar(x, y) {
                        self.finish_rename(true);
                        if self.focus == Focus::Find {
                            self.set_focus(Focus::Terminal);
                        }
                        self.paste_primary_selection();
                    }
                }
            }
        }
    }
}
