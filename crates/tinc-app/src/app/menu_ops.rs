//! 原生菜单栏、右键上下文菜单及字体/Shell/SSH 弹出菜单处理。

use crate::i18n::tr;
use super::*;

/// 系统菜单在第一项上方留出的外框内边距（逻辑像素，对齐 Winc `MENU_TOP_PADDING`）。
const MENU_TOP_PADDING: f32 = 5.0;
/// 按钮下方弹出的菜单与按钮底边的间距（逻辑像素，对齐 Winc `MENU_GAP`）。
const MENU_GAP: f32 = 4.0;
/// 按钮下方弹出菜单的纵向偏移（`MENU_GAP + MENU_TOP_PADDING = 9.0`）。
pub(super) const MENU_BELOW_OFFSET: f32 = MENU_GAP + MENU_TOP_PADDING;

impl TincApp {
    /// 执行顶部菜单栏或右键菜单触发的命令。
    pub fn execute_menu_command(&mut self, cmd: MenuCommand) {
        if self.window_host.confirm.is_some() {
            return;
        }
        match cmd {
            MenuCommand::Settings => {
                if self.window_host.flags.is_settings_window || self.settings.open {
                    self.close_settings();
                } else {
                    self.window_host.shell.open_settings(None);
                }
                self.request_redraw();
            }
            MenuCommand::Shortcuts => {
                self.window_host.shell.open_settings(Some(settings::Page::Shortcuts));
            }
            MenuCommand::About => {
                self.window_host.shell.open_settings(Some(settings::Page::About));
            }
            MenuCommand::ReleaseNotes => self.open_release_notes(),
            MenuCommand::OpenGitHub => links::open_url(&update::repo_url()),
            MenuCommand::CheckForUpdates => self.start_update_check(true),
            MenuCommand::NewTab => self.new_tab(self.active_cwd()),
            MenuCommand::ReopenClosedTab => self.reopen_closed_tab(),
            MenuCommand::NewTabWithShell(idx) => {
                if let Some(choice) = self.runtime_caches.probes.shells.get(idx).cloned() {
                    let cwd = self.active_cwd();
                    self.new_tab_with_shell(cwd, Some((choice.program, choice.args)));
                }
            }
            MenuCommand::NewWindow => self.window_host.shell.open_window(),
            MenuCommand::SplitRight => self.split_active_tab(),
            MenuCommand::SplitDown => self.split_active_tab_down(),
            MenuCommand::ToggleZoomPane => self.toggle_zoom_pane(),
            MenuCommand::EqualizeSplits => self.equalize_splits(),
            MenuCommand::SwapPaneNext => self.swap_pane_next(),
            MenuCommand::DetachPane => {
                if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
                    let pane_id = tab.id;
                    self.detach_pane_to_tab(self.tabs_state.active, pane_id);
                }
            }
            MenuCommand::DuplicateTab(idx) => self.duplicate_tab(idx),
            MenuCommand::MoveTabToNewWindow(_) | MenuCommand::MoveTabToWindow(_) => {}
            MenuCommand::ToggleBroadcastInput => self.toggle_broadcast_input(),
            MenuCommand::ToggleQuickTerminal => {}
            MenuCommand::ToggleAgentPanel => self.toggle_agent_panel(),
            MenuCommand::ToggleLockPane => self.toggle_lock_active_pane(),
            MenuCommand::SendToAgent => self.send_to_agent_auto(),
            MenuCommand::ClosePane => {
                if self.window_host.flags.is_settings_window {
                    self.close_settings();
                } else {
                    self.close_active_pane();
                }
            }
            MenuCommand::CloseWindow => self.request_close_window(),
            MenuCommand::Cut => {
                let focus = self.focus;
                let selected = self
                    .active_text_field()
                    .map(|f| f.selected_text().to_owned())
                    .unwrap_or_default();
                if !selected.is_empty() {
                    if let Some(cb) = self.clipboard_mut() {
                        let _ = cb.set_text(&selected);
                    }
                    if let Some(field) = self.focused_field_mut() {
                        field.insert("");
                    }
                    match focus {
                        Focus::SettingsSearch => self.settings.scroll = 0.0,
                        Focus::SettingsAgentArgs => self.settings.command_preview_copied = false,
                        Focus::Find => self.recompute_find(),
                        Focus::GlobalFind => self.recompute_global_find(),
                        _ => {}
                    }
                    self.request_redraw();
                }
            }
            MenuCommand::Copy => match self.focus {
                Focus::Terminal => self.copy_selection(false),
                _ => {
                    let selected = self
                        .active_text_field()
                        .map(|f| f.selected_text().to_owned())
                        .unwrap_or_default();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
            },
            MenuCommand::Paste => match self.focus {
                Focus::Terminal => self.paste_clipboard(),
                focus => {
                    let text = self.clipboard_mut().and_then(|cb| cb.get_text().ok());
                    if let Some(raw) = text {
                        let text: std::borrow::Cow<'_, str> = if focus == Focus::SettingsAgentArgs
                            && (raw.contains('\n') || raw.contains('\r'))
                        {
                            let flat = raw
                                .split(['\r', '\n'])
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ");
                            std::borrow::Cow::Owned(flat)
                        } else {
                            std::borrow::Cow::Borrowed(raw.as_str())
                        };
                        if let Some(field) = self.focused_field_mut() {
                            field.insert(&text);
                            match focus {
                                Focus::SettingsSearch => self.settings.scroll = 0.0,
                                Focus::SettingsAgentArgs if !text.is_empty() => {
                                    self.settings.command_preview_copied = false;
                                }
                                Focus::Find => self.recompute_find(),
                                Focus::GlobalFind => self.recompute_global_find(),
                                _ => {}
                            }
                            self.request_redraw();
                        }
                    }
                }
            },
            MenuCommand::SelectAll => match self.focus {
                Focus::Terminal => {
                    self.pointer.rect_select = None;
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.select_all();
                        self.request_redraw();
                    }
                }
                _ => {
                    if let Some(field) = self.focused_field_mut() {
                        field.select_all();
                        self.request_redraw();
                    }
                }
            },
            MenuCommand::Find => self.open_find(),
            MenuCommand::GlobalFind => {
                if self.tabs_state.search_state.global_find.is_some() {
                    self.close_global_find();
                } else {
                    self.open_global_find();
                }
            }
            MenuCommand::Clear => {
                if let Some(tab_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
                    self.send_to_pane_transport(tab_id, &ToHelper::Clear { tab: tab_id });
                }
            }
            MenuCommand::ZoomIn => self.step_zoom(Some(true)),
            MenuCommand::ZoomOut => self.step_zoom(Some(false)),
            MenuCommand::ZoomReset => self.step_zoom(None),
            MenuCommand::PrevTab => self.cycle_tab(false),
            MenuCommand::NextTab => self.cycle_tab(true),
            MenuCommand::PrevPane => self.cycle_pane(false),
            MenuCommand::NextPane => self.cycle_pane(true),
            MenuCommand::FocusPaneLeft => self.focus_pane_dir(PaneDir::Left),
            MenuCommand::FocusPaneRight => self.focus_pane_dir(PaneDir::Right),
            MenuCommand::FocusPaneUp => self.focus_pane_dir(PaneDir::Up),
            MenuCommand::FocusPaneDown => self.focus_pane_dir(PaneDir::Down),
            MenuCommand::NextAttention => {
                let _ = self.jump_next_attention();
            }
            MenuCommand::PrevBlock => self.jump_block(true),
            MenuCommand::NextBlock => self.jump_block(false),
            MenuCommand::FoldOutput => self.fold_active_block(true),
            MenuCommand::UnfoldOutput => self.fold_active_block(false),
            MenuCommand::RenameTab(i) => self.start_rename(i),
            MenuCommand::TogglePinTab(i) => self.toggle_pin_tab(i),
            MenuCommand::CloseTab(i) => self.close_tab(i),
            MenuCommand::CloseOtherTabs(i) => self.close_other_tabs(i),
            MenuCommand::CopyCommand(id) => self.copy_block_command(id),
            MenuCommand::CopyOutput(id) => self.copy_block_output(id),
            MenuCommand::RerunCommand(id) => self.rerun_block_command(id),
            MenuCommand::SendBlockToAgent(id) => self.send_block_to_agent(id),
            MenuCommand::UiFontDefault => self.apply_ui_font(None),
            MenuCommand::UiFont(i) => {
                if let Some(family) = cpui_render::installed_fonts().get(i) {
                    let next = settings::choose_primary_font(
                        self.config.ui_font.as_deref(),
                        &family.name,
                    );
                    self.apply_ui_font(Some(next));
                }
            }
            MenuCommand::UiFallbackFont(i) => {
                if let Some(family) = cpui_render::installed_fonts().get(i)
                    && let Some(next) = settings::toggle_fallback_font(
                        self.config.ui_font.as_deref(),
                        &family.name,
                    )
                {
                    self.apply_ui_font(Some(next));
                }
            }
            MenuCommand::TermFontDefault => self.apply_term_font(None),
            MenuCommand::TermFont(i) => {
                if let Some(family) = cpui_render::installed_fonts().get(i) {
                    let next = settings::choose_primary_font(
                        self.config.terminal_font.as_deref(),
                        &family.name,
                    );
                    self.apply_term_font(Some(next));
                }
            }
            MenuCommand::TermFallbackFont(i) => {
                if let Some(family) = cpui_render::installed_fonts().get(i)
                    && let Some(next) = settings::toggle_fallback_font(
                        self.config.terminal_font.as_deref(),
                        &family.name,
                    )
                {
                    self.apply_term_font(Some(next));
                }
            }
            MenuCommand::DefaultShellSystem => {
                self.config.terminal_shell = None;
                self.save_config();
            }
            MenuCommand::DefaultShell(i) => {
                if let Some(choice) = self.runtime_caches.probes.shells.get(i) {
                    self.config.terminal_shell = Some(settings::format_shell_command(choice));
                    self.save_config();
                }
            }
            MenuCommand::StartFolderDefault => {
                self.config.terminal_start_folder = None;
                self.save_config();
            }
            MenuCommand::StartFolderChoose => self.choose_start_folder(),
            MenuCommand::DefaultAgentAuto => {
                if self.prefs_state.prefs.default_agent.is_some() {
                    self.prefs_state.prefs.default_agent = None;
                    self.apply_prefs_change(false);
                }
            }
            MenuCommand::DefaultAgent(i) => {
                if let Some(&kind) = crate::agent::AgentKind::ALL.get(i)
                    && self.prefs_state.prefs.default_agent != Some(kind)
                {
                    self.prefs_state.prefs.default_agent = Some(kind);
                    self.apply_prefs_change(false);
                }
            }
            MenuCommand::InlineAgentTarget(i) => {
                if let Some(&kind) = crate::agent::AgentKind::ALL.get(i) {
                    self.set_inline_agent_target(kind);
                }
            }
            MenuCommand::NewAgentTab(i) => {
                if let Some(&kind) = crate::agent::AgentKind::ALL.get(i)
                    && kind.supports_tui()
                {
                    self.open_new_agent_tab(kind);
                }
            }
            MenuCommand::SettingChoice(idx) => {
                if let Some(key) = self.settings.active_popup_key.take() {
                    match settings::apply_setting_choice(
                        key,
                        idx,
                        &mut self.config,
                        &mut self.prefs_state.prefs,
                    ) {
                        settings::HitEffect::ConfigChanged => self.save_config(),
                        settings::HitEffect::PrefsChanged => self.apply_prefs_change(true),
                        settings::HitEffect::ConfirmAgentAllowAll => {
                            self.confirm_agent_allow_all();
                        }
                        _ => {}
                    }
                }
            }
            MenuCommand::NewHcTab => self.new_hc_tab(),
            MenuCommand::AttachHcMenu => self.open_hc_attach_picker(),
            MenuCommand::AttachHcTerminal(i) => {
                if let Some(item) = self.transport_state.hc_runtime.live_cache.get(i).cloned() {
                    self.attach_hc_terminal(item.address, item.cwd);
                }
            }
            MenuCommand::CopyHcAddress(i) => self.copy_tab_hc_address(i),
            MenuCommand::RemoteHcMachinesMenu => self.open_hc_machines_picker(),
            MenuCommand::NewHcTabOnMachine(i) => {
                if let Some(machine) = self.transport_state.hc_runtime.machines_cache.get(i).cloned() {
                    self.new_hc_tab_on_machine(machine.name);
                }
            }
            MenuCommand::ConnectSshHost(i) => {
                if let Some(host) = self.runtime_caches.ssh_hosts_cache.get(i).cloned() {
                    self.connect_ssh_host(host);
                }
            }
            MenuCommand::PickSearchHistory(i) => self.pick_search_history(i),
            MenuCommand::ClearSearchHistory => self.clear_search_history(),
        }
    }

    /// 按最近连接置顶 + 字母排序重排列表并追加到弹出菜单，置顶与常规项之间自动插入分隔线。
    #[cfg(target_os = "macos")]
    pub(super) fn append_ordered_entries<T>(
        entries: &mut Vec<crate::menu::PopupEntry>,
        items: &mut [T],
        key: impl Fn(&T) -> &str,
        recents: &[String],
        mut make: impl FnMut(usize, &T) -> crate::menu::PopupEntry,
    ) {
        let recent_count = state::order_with_recents(items, key, recents);
        for (i, item) in items.iter().enumerate() {
            if recent_count > 0 && i == recent_count {
                entries.push(crate::menu::PopupEntry::Separator);
            }
            entries.push(make(i, item));
        }
    }

    /// 记录最近连接的远程主机名（SSH / Herdr 机器）并跨窗口同步落盘。
    pub(super) fn record_recent_remote(&mut self, host: &str) {
        if state::remember_recent_in(&mut self.tabs_state.search_state.shared_history.recent_remotes, host, state::MAX_RECENT_REMOTES) {
            self.notify_settings_changed();
        }
    }

    /// 在新标签中连接到本机 `~/.ssh/config` 中的指定 SSH 主机。
    pub(super) fn connect_ssh_host(&mut self, host: String) {
        self.record_recent_remote(&host);
        if self.use_hc_backend() {
            self.open_hc_ssh_url(SshUrlSpec {
                target: host.clone(),
                host_name: host.clone(),
                cwd: String::new(),
                ssh_args: vec![host],
            });
        } else {
            self.new_tab_with_ssh(vec![host.clone()], host);
        }
    }

    pub(super) fn apply_ui_font(&mut self, value: Option<String>) {
        if configured_fonts(&value)
            .into_iter()
            .any(|spec| spec.check().is_err())
        {
            return;
        }
        self.config.ui_font = value;
        self.save_config();
    }

    pub(super) fn apply_term_font(&mut self, value: Option<String>) {
        if configured_fonts(&value)
            .into_iter()
            .any(|spec| spec.check().is_err())
        {
            return;
        }
        self.config.terminal_font = value;
        self.save_config();
    }

    #[cfg(target_os = "macos")]
    pub(super) fn choose_start_folder(&mut self) {
        let current = self
            .config
            .terminal_start_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        if let Some(path) = crate::macos::pick_folder(current.as_deref()) {
            self.config.terminal_start_folder = Some(path.to_string_lossy().into_owned());
            self.save_config();
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn choose_start_folder(&mut self) {}

    /// 在界面逻辑坐标 `(x, y)` 左对齐弹出原生菜单：弹出前先补绘脏帧，并按 `ui_zoom` 换算为窗口点坐标。
    #[cfg(target_os = "macos")]
    pub(super) fn popup_menu_at(
        &mut self,
        x: f32,
        y: f32,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.popup_menu_placed(x, y, false, 0.0, entries);
    }

    /// 在界面逻辑坐标 `(x, y)` 右对齐弹出原生菜单（`(x, y)` 作为菜单右上角，向左展开）。
    #[cfg(target_os = "macos")]
    pub(super) fn popup_menu_right(
        &mut self,
        x: f32,
        y: f32,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.popup_menu_placed(x, y, true, 0.0, entries);
    }

    /// 在右侧控件 `rect` 下方右对齐弹出原生下拉菜单（对齐 Winc 设置项下拉菜单：最小宽度等于控件宽度，超出时向左展开）。
    #[cfg(target_os = "macos")]
    pub(super) fn popup_menu_below_right(
        &mut self,
        rect: Rect,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.popup_menu_placed(
            rect.right(),
            rect.bottom() + MENU_BELOW_OFFSET,
            true,
            rect.w,
            entries,
        );
    }

    #[cfg(target_os = "macos")]
    fn popup_menu_placed(
        &mut self,
        x: f32,
        y: f32,
        right_aligned: bool,
        min_width: f32,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.dismiss_tooltip();
        self.dismiss_popover(false);
        if self.window_host.flags.dirty {
            self.redraw();
        }
        let Some(window) = self.window_host.window.clone() else {
            return;
        };
        let zoom = self.ui_zoom_factor();
        crate::macos::popup_menu(
            &window,
            x * zoom,
            y * zoom,
            right_aligned,
            min_width * zoom,
            entries,
        );
        // 原生 NSMenu 嵌套事件循环会吞掉松键与离开事件，关闭后主动清悬停态避免按钮高亮卡住。
        if self.tabs_state.header_state.hover_state.hover.take().is_some() || self.settings.hover.take().is_some() {
            self.request_redraw();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_ui_font_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::UiFontMenu) else {
            return;
        };
        let entries = settings::ui_font_menu_entries(self.config.ui_font.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_ui_font_menu(&mut self) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_term_font_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::TermFontMenu) else {
            return;
        };
        let entries = settings::term_font_menu_entries(self.config.terminal_font.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_term_font_menu(&mut self) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_default_shell_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::DefaultShellMenu) else {
            return;
        };
        let entries =
            settings::default_shell_menu_entries(&self.runtime_caches.probes.shells, self.config.terminal_shell.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_default_shell_menu(&mut self) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_start_folder_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::StartFolderMenu) else {
            return;
        };
        let entries =
            settings::start_folder_menu_entries(self.config.terminal_start_folder.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_start_folder_menu(&mut self) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_default_agent_menu(&mut self) {
        self.ensure_installed_agents_probed();
        let Some(rect) = self.settings.rect_of(settings::Hit::DefaultAgentMenu) else {
            return;
        };
        let entries = settings::default_agent_menu_entries(
            &self.settings.installed_agents,
            self.prefs_state.prefs.default_agent,
        );
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_default_agent_menu(&mut self) {}

    /// 在当前活动目录新建一个直接运行指定 Agent 交互式 TUI 的终端标签。
    pub(super) fn open_new_agent_tab(&mut self, kind: crate::agent::AgentKind) {
        let shell = crate::agent::resolve_agent_tui_shell(
            kind,
            self.config.terminal_shell.as_deref(),
        );
        self.new_tab_with_shell(self.active_cwd(), Some(shell));
    }

    /// 点击行内快捷指令的 Agent 图标时，在图标下方弹出与设置页同款的原生 Agent 选择菜单。
    #[cfg(target_os = "macos")]
    pub(super) fn show_inline_agent_menu(&mut self, rect: Rect) {
        let is_remote = self
            .tabs_state.agent_panel.inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.is_remote);
        if !is_remote {
            self.ensure_installed_agents_probed();
        }
        let current = self.tabs_state.agent_panel.inline_agent.active.as_ref().and_then(|p| p.target_agent);
        let entries = settings::agent_menu_entries(
            self.inline_agent_target_mask(),
            current,
            MenuCommand::InlineAgentTarget,
        );
        if !entries.is_empty() {
            self.popup_menu_at(rect.x, rect.bottom() + MENU_BELOW_OFFSET, &entries);
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_inline_agent_menu(&mut self, _rect: Rect) {
        self.cycle_inline_agent_target();
    }

    /// 未检测到本机可用 AI Agent 时的统一提示。
    pub(super) fn notify_no_installed_agent(&mut self) {
        self.show_notice_level(
            super::NoticeLevel::Info,
            tr("未检测到已安装的 AI Agent", "No installed AI Agents detected").to_owned(),
        );
    }

    /// 点击顶栏「新建 Agent 终端」按钮时，复用同款原生 Agent 菜单选择已安装且支持交互式 TUI 的 Agent 并新建终端运行。
    #[cfg(target_os = "macos")]
    pub(super) fn show_new_agent_tab_menu(&mut self, rect: Rect) {
        if !self.runtime_caches.probes.agents_probed {
            self.runtime_caches.probes.pending_new_agent_tab_menu = Some(rect);
            self.ensure_installed_agents_probed();
            return;
        }
        let tui_mask =
            crate::agent::AgentKind::filter_tui_mask(self.effective_installed_agents_mask());
        let entries = settings::agent_menu_entries(tui_mask, None, MenuCommand::NewAgentTab);
        if entries.is_empty() {
            self.notify_no_installed_agent();
            return;
        }
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_new_agent_tab_menu(&mut self, rect: Rect) {
        if !self.runtime_caches.probes.agents_probed {
            self.runtime_caches.probes.pending_new_agent_tab_menu = Some(rect);
            self.ensure_installed_agents_probed();
            return;
        }
        let tui_mask =
            crate::agent::AgentKind::filter_tui_mask(self.effective_installed_agents_mask());
        if let Some(kind) = crate::agent::first_agent_in_mask(tui_mask) {
            self.open_new_agent_tab(kind);
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_setting_menu(&mut self, key: settings::SettingKey) {
        let Some(rect) = self.settings.rect_of(settings::Hit::SettingMenu(key)) else {
            return;
        };
        self.settings.active_popup_key = Some(key);
        let entries = settings::setting_menu_entries(key, &self.config, &self.prefs_state.prefs);
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_setting_menu(&mut self, _key: settings::SettingKey) {}

    #[cfg(target_os = "macos")]
    fn build_connect_menu_entries(
        &mut self,
        include_empty_placeholder: bool,
    ) -> Vec<crate::menu::PopupEntry> {
        use crate::menu::PopupEntry;
        self.runtime_caches.ssh_hosts_cache = local_ssh_hosts_cached();
        let mut entries: Vec<PopupEntry> = Vec::with_capacity(self.runtime_caches.ssh_hosts_cache.len() + 5);
        Self::append_ordered_entries(
            &mut entries,
            &mut self.runtime_caches.ssh_hosts_cache,
            String::as_str,
            &self.tabs_state.search_state.shared_history.recent_remotes,
            |i, host| PopupEntry::item(host.clone(), MenuCommand::ConnectSshHost(i), true),
        );
        if entries.is_empty() && include_empty_placeholder {
            entries.push(PopupEntry::item(
                tr("未在 ~/.ssh/config 中找到 SSH 主机", "No SSH hosts found in ~/.ssh/config"),
                MenuCommand::NewTab,
                false,
            ));
        }
        if self.transport_state.hc_runtime.available {
            if !entries.is_empty() {
                entries.push(PopupEntry::Separator);
            }
            entries.push(PopupEntry::item(
                tr("新建 Herdr 终端", "New Herdr Terminal"),
                MenuCommand::NewHcTab,
                true,
            ));
            entries.push(PopupEntry::item(
                tr("附加到运行中终端…", "Attach to Running Terminal…"),
                MenuCommand::AttachHcMenu,
                true,
            ));
            entries.push(PopupEntry::item(
                tr("在远程机器新建终端…", "New Terminal on Remote Machine…"),
                MenuCommand::RemoteHcMachinesMenu,
                true,
            ));
        }
        entries
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_connect_menu(&mut self, rect: Rect) {
        if !self.runtime_caches.probes.connect_probed {
            self.runtime_caches.probes.pending_connect_menu = Some(rect);
            self.window_host.shell.request_connect_probe();
            self.request_redraw();
            return;
        }
        let entries = self.build_connect_menu_entries(true);
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_connect_menu(&mut self, _rect: Rect) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_search_history_menu(&mut self, rect: Rect) {
        use crate::menu::PopupEntry;
        let mut entries: Vec<PopupEntry> = self
            .tabs_state.search_state.shared_history.search_history
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let single_line = entry.replace('\n', "↵");
                let label = if single_line.chars().count() > 48 {
                    let mut s: String = single_line.chars().take(48).collect();
                    s.push('…');
                    s
                } else {
                    single_line
                };
                PopupEntry::item(label, MenuCommand::PickSearchHistory(i), true)
            })
            .collect();
        if entries.is_empty() {
            entries.push(PopupEntry::item(
                tr("暂无搜索历史", "No Search History"),
                MenuCommand::ClearSearchHistory,
                false,
            ));
        } else {
            entries.push(PopupEntry::Separator);
            entries.push(PopupEntry::item(
                tr("清空搜索历史", "Clear Search History"),
                MenuCommand::ClearSearchHistory,
                true,
            ));
        }
        self.popup_menu_below_right(rect, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_search_history_menu(&mut self, _rect: Rect) {}

    #[cfg(target_os = "macos")]
    fn show_tab_bar_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        if !self.runtime_caches.probes.shells_probed {
            self.runtime_caches.probes.shells = terminal::detect_local_shells();
            self.runtime_caches.probes.shells_probed = true;
        }
        if !self.runtime_caches.probes.connect_probed {
            ssh_config::refresh_ssh_hosts_blocking();
            self.transport_state.hc_runtime.available = hc::is_available(&self.transport_state.hc_runtime.config);
            self.runtime_caches.probes.connect_probed = true;
        }
        let can_reopen = !self.tabs_state.session_lifecycle.closed_tabs.is_empty();

        let mut entries = vec![PopupEntry::item(
            tr("新建标签", "New Tab"),
            MenuCommand::NewTab,
            true,
        )];
        if self.runtime_caches.probes.shells.len() > 1 {
            let shell_items = self
                .runtime_caches.probes.shells
                .iter()
                .enumerate()
                .map(|(i, choice)| {
                    PopupEntry::item(choice.name.clone(), MenuCommand::NewTabWithShell(i), true)
                })
                .collect();
            entries.push(PopupEntry::Submenu {
                title: tr("使用指定 Shell 新建", "New Tab with Shell").into(),
                items: shell_items,
            });
        }
        entries.push(PopupEntry::item(
            tr("恢复标签", "Reopen Closed Tab"),
            MenuCommand::ReopenClosedTab,
            can_reopen,
        ));

        let connect_items = self.build_connect_menu_entries(false);
        if !connect_items.is_empty() {
            entries.push(PopupEntry::Separator);
            entries.push(PopupEntry::Submenu {
                title: tr("新建远程终端…", "New Remote Terminal…").into(),
                items: connect_items,
            });
        }

        self.popup_menu_at(x, y, &entries);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        if self.tabs_state.search_state.global_find.is_some() {
            return;
        }
        if let Some(&(_, HeaderHit::Tab(i))) =
            self.tabs_state.header_state.header_hits.iter().find(|(r, _)| r.contains(x, y))
        {
            self.activate_tab(i);
            let pinned = self.is_tab_pinned(i);
            let has_other_unpinned = (0..self.tabs_state.tabs.len())
                .any(|j| j != i && !self.is_tab_pinned(j));
            let has_splits = self
                .tabs_state.tabs
                .get(i)
                .is_some_and(|t| t.pane_count() > 1);
            let has_hc_addr = self
                .tabs_state.tabs
                .get(i)
                .and_then(|t| self.tab_hc_address(t))
                .is_some();
            let mut entries = vec![
                // 标签管理
                PopupEntry::item(tr("重命名标签", "Rename Tab"), MenuCommand::RenameTab(i), true),
                PopupEntry::item(tr("复制标签", "Duplicate Tab"), MenuCommand::DuplicateTab(i), true),
                PopupEntry::item(
                    if pinned { tr("取消固定", "Unpin Tab") } else { tr("固定标签", "Pin Tab") },
                    MenuCommand::TogglePinTab(i),
                    true,
                ),
            ];
            if !self.runtime_caches.other_windows.is_empty() {
                let mut move_items: Vec<PopupEntry> = self
                    .runtime_caches.other_windows
                    .iter()
                    .map(|(key, label)| {
                        PopupEntry::item(label.clone(), MenuCommand::MoveTabToWindow(*key), true)
                    })
                    .collect();
                if self.tabs_state.tabs.len() > 1 {
                    move_items.push(PopupEntry::Separator);
                    move_items.push(PopupEntry::item(
                        tr("新建窗口", "New Window"),
                        MenuCommand::MoveTabToNewWindow(i),
                        true,
                    ));
                }
                entries.push(PopupEntry::Submenu {
                    title: tr("移至窗口", "Move Tab to Window").into(),
                    items: move_items,
                });
            } else if self.tabs_state.tabs.len() > 1 {
                entries.push(PopupEntry::item(
                    tr("移至新窗口", "Move Tab to New Window"),
                    MenuCommand::MoveTabToNewWindow(i),
                    true,
                ));
            }
            let (can_split_right, can_split_down) = self
                .tabs_state.tabs
                .get(i)
                .map_or((false, false), |t| self.split_pane_availability(t.id));
            entries.extend([
                // 分屏操作
                PopupEntry::Separator,
                PopupEntry::item(
                    tr("向右拆分", "Split Right"),
                    MenuCommand::SplitRight,
                    can_split_right,
                ),
                PopupEntry::item(
                    tr("向下拆分", "Split Down"),
                    MenuCommand::SplitDown,
                    can_split_down,
                ),
                PopupEntry::item(
                    tr("均分窗格", "Equalize Panes"),
                    MenuCommand::EqualizeSplits,
                    has_splits,
                ),
            ]);
            if has_hc_addr {
                entries.push(PopupEntry::Separator);
                entries.push(PopupEntry::item(
                    tr("复制 Herdr 地址", "Copy Herdr Address"),
                    MenuCommand::CopyHcAddress(i),
                    true,
                ));
            }
            // 关闭操作
            entries.push(PopupEntry::Separator);
            entries.push(PopupEntry::item(
                tr("关闭其他标签", "Close Other Tabs"),
                MenuCommand::CloseOtherTabs(i),
                has_other_unpinned,
            ));
            entries.push(PopupEntry::item(
                tr("关闭标签", "Close Tab"),
                MenuCommand::CloseTab(i),
                true,
            ));
            self.popup_menu_at(x, y, &entries);
            return;
        }
        if y < HEADER_HEIGHT {
            if x >= self.tabs_state.header_state.tab_area.x
                && x < self.tabs_state.header_state.tab_area.right()
                && !self.tabs_state.header_state.header_hits.iter().any(|(r, _)| r.contains(x, y))
            {
                self.finish_rename(true);
                self.show_tab_bar_context_menu(x, y);
            }
            return;
        }
        if self.in_agent_sidebar(x, y) {
            return;
        }
        self.finish_rename(true);
        if self.focus == Focus::Find {
            self.set_focus(Focus::Terminal);
        }
        if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
            let rects = self.pane_rects_opt(self.tabs_state.active, tab);
            if let Some(at) = rects.iter().position(|r| r.is_some_and(|r| r.contains(x, y)))
                && at != tab.pane_at()
            {
                self.focus_pane(at);
            }
        }
        let has_selection = self
            .tabs_state.tabs
            .get(self.tabs_state.active)
            .is_some_and(|t| self.has_selection_for(t));
        let block_info = self.point_at(x, y).and_then(|pt| {
            let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
            let idx = tab.block_at(pt.line)?;
            let b = tab.blocks.get(idx)?;
            let has_cmd = !b.text.trim().is_empty();
            let has_out = b.output.is_some_and(|o| tab.block_end(b) > o);
            Some((b.id, has_cmd, has_out))
        });
        let mut entries: Vec<PopupEntry> = vec![
            PopupEntry::item(tr("复制", "Copy"), MenuCommand::Copy, has_selection),
            PopupEntry::item(tr("粘贴", "Paste"), MenuCommand::Paste, true),
            PopupEntry::item(tr("全选", "Select All"), MenuCommand::SelectAll, true),
        ];
        if has_selection {
            entries.push(PopupEntry::item(
                tr("发送选区给 Agent", "Send Selection to Agent"),
                MenuCommand::SendToAgent,
                true,
            ));
        }
        if let Some((block_id, has_cmd, has_out)) = block_info {
            entries.push(PopupEntry::Separator);
            entries.push(PopupEntry::item(
                tr("复制命令", "Copy Command"),
                MenuCommand::CopyCommand(block_id),
                has_cmd,
            ));
            entries.push(PopupEntry::item(
                tr("复制输出", "Copy Output"),
                MenuCommand::CopyOutput(block_id),
                has_out,
            ));
            entries.push(PopupEntry::item(
                tr("重新运行", "Rerun Command"),
                MenuCommand::RerunCommand(block_id),
                has_cmd,
            ));
            entries.push(PopupEntry::item(
                tr("发送命令与输出给 Agent", "Send Command & Output to Agent"),
                MenuCommand::SendBlockToAgent(block_id),
                has_cmd || has_out,
            ));
        }
        let pane_count = self.tabs_state.tabs.get(self.tabs_state.active).map_or(0, |t| t.pane_count());
        let zoomed = self.active_tab_zoomed();
        let broadcasting = self.active_tab_broadcast().is_some();
        // 分屏与窗格布局
        entries.push(PopupEntry::Separator);
        entries.push(PopupEntry::item(
            tr("向右拆分", "Split Right"),
            MenuCommand::SplitRight,
            true,
        ));
        entries.push(PopupEntry::item(
            tr("向下拆分", "Split Down"),
            MenuCommand::SplitDown,
            true,
        ));
        if pane_count > 1 {
            entries.push(PopupEntry::item(
                if zoomed { tr("还原窗格", "Restore Pane") } else { tr("放大窗格", "Zoom Pane") },
                MenuCommand::ToggleZoomPane,
                true,
            ));
            entries.push(PopupEntry::item(
                tr("与下一窗格互换位置", "Swap with Next Pane"),
                MenuCommand::SwapPaneNext,
                true,
            ));
            entries.push(PopupEntry::item(
                tr("拆出为独立标签", "Detach Pane to New Tab"),
                MenuCommand::DetachPane,
                true,
            ));
        }
        // 输入控制与保护
        entries.push(PopupEntry::Separator);
        if pane_count > 1 {
            entries.push(PopupEntry::item(
                if broadcasting {
                    tr("停止广播输入", "Stop Broadcasting Input")
                } else {
                    tr("广播输入到所有窗格", "Broadcast Input to All Panes")
                },
                MenuCommand::ToggleBroadcastInput,
                true,
            ));
        }
        let locked = self.active_pane_locked();
        entries.push(
            PopupEntry::item(
                if locked { tr("解锁窗格", "Unlock Pane") } else { tr("锁定窗格", "Lock Pane") },
                MenuCommand::ToggleLockPane,
                true,
            )
            .with_subtitle(if locked { tr("允许外部写入", "Allow external writes") } else { tr("防止外部写入", "Prevent external writes") }),
        );
        // 查找与清屏
        entries.push(PopupEntry::Separator);
        entries.extend([
            PopupEntry::item(tr("查找…", "Find…"), MenuCommand::Find, true),
            PopupEntry::item(tr("清屏", "Clear"), MenuCommand::Clear, true),
        ]);
        self.popup_menu_at(x, y, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_context_menu(&mut self, _x: f32, _y: f32) {}
}
