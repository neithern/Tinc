//! 原生菜单栏、右键上下文菜单及字体/Shell/SSH 弹出菜单处理。

use std::borrow::Cow;
use crate::i18n::tr;
use super::*;

/// 系统菜单在第一项上方留出的外框内边距（逻辑像素，对齐 Winc `MENU_TOP_PADDING`）。
const MENU_TOP_PADDING: f32 = 5.0;
/// 按钮下方弹出的菜单与按钮底边的间距（逻辑像素，对齐 Winc `MENU_GAP`）。
const MENU_GAP: f32 = 4.0;
/// 按钮下方弹出菜单的纵向偏移（`MENU_GAP + MENU_TOP_PADDING = 9.0`）。
pub(super) const MENU_BELOW_OFFSET: f32 = MENU_GAP + MENU_TOP_PADDING;

impl TincApp {
    /// 当前可用的本机 Shell 列表：探测结果叠加 `terminal.shells` 自定义项。
    pub(crate) fn effective_shells(&self) -> Vec<ShellChoice> {
        terminal::merge_custom_shells(
            &self.runtime_caches.probes.shells,
            &self.config.terminal_shells,
        )
    }

    /// 执行顶部菜单栏或右键菜单触发的命令。
    pub fn execute_menu_command(&mut self, cmd: MenuCommand) {
        if self.window_host.confirm.is_some() {
            return;
        }
        if self.tabs_state.search_state.command_palette.is_some()
            && !matches!(
                cmd,
                MenuCommand::ShowCommands
                    | MenuCommand::QuickOpenDir
                    | MenuCommand::GlobalFind
                    | MenuCommand::Copy
                    | MenuCommand::Paste
                    | MenuCommand::Cut
                    | MenuCommand::SelectAll
            )
        {
            self.close_command_palette();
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
            MenuCommand::CliManual => self.open_cli_manual(),
            MenuCommand::OpenGitHub => links::open_url(&update::repo_url()),
            MenuCommand::CheckForUpdates => self.start_update_check(true),
            MenuCommand::NewTab => self.new_tab(self.active_cwd()),
            MenuCommand::ReopenClosedTab => self.reopen_closed_tab(),
            MenuCommand::NewTabWithShell(idx) => {
                let choice = self.effective_shells().get(idx).cloned();
                if let Some(choice) = choice {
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
                        Focus::SettingsField(field) => self.on_settings_field_edited(field),
                        Focus::Find => self.recompute_find(),
                        Focus::CommandPalette => self.recompute_command_palette(),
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
                        let text: std::borrow::Cow<'_, str> = if matches!(
                            focus,
                            Focus::SettingsField(
                                settings::SettingsTextField::AgentExtraArgs
                                    | settings::SettingsTextField::TerminalFontFeatures
                            )
                        ) && (raw.contains('\n') || raw.contains('\r'))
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
                                Focus::SettingsField(field) if !text.is_empty() => {
                                    self.on_settings_field_edited(field);
                                }
                                Focus::Find => self.recompute_find(),
                                Focus::CommandPalette => self.recompute_command_palette(),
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
                self.toggle_command_palette_mode(super::palette::PaletteMode::GlobalFind);
            }
            MenuCommand::ShowCommands => {
                self.toggle_command_palette_mode(super::palette::PaletteMode::Commands);
            }
            MenuCommand::QuickOpenDir => {
                self.toggle_command_palette_mode(super::palette::PaletteMode::Directory);
            }
            MenuCommand::Clear => {
                if let Some(tab_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
                    self.send_to_pane_transport(tab_id, &ToHelper::Clear { tab: tab_id });
                }
            }
            MenuCommand::OpenLink => {
                if let Some(target) = self.tabs_state.header_state.hover_state.context_menu_link.take() {
                    self.open_link_target(target);
                }
            }
            MenuCommand::CopyLink => {
                if let Some(target) = self.tabs_state.header_state.hover_state.context_menu_link.take() {
                    let text = links::copy_link_text(&target);
                    if let Some(cb) = self.clipboard_mut() {
                        let _ = cb.set_text(text);
                    }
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
                let choice = self.effective_shells().get(i).cloned();
                if let Some(choice) = choice {
                    self.config.terminal_shell = Some(settings::format_shell_command(&choice));
                    self.save_config();
                }
            }
            MenuCommand::StartFolderDefault => {
                self.config.terminal_start_folder = None;
                self.save_config();
            }
            MenuCommand::StartFolderChoose => self.choose_start_folder(),
            MenuCommand::InlineAgentTarget(i) => {
                if let Some(&kind) = crate::agent::AgentKind::ALL.get(i) {
                    self.set_inline_agent_target(super::inline_agent::InlineAgentTarget::Builtin(kind));
                }
            }
            MenuCommand::InlineCustomAgentTarget(i) => {
                if let Some(agent) = self.prefs_state.prefs.custom_agents.get(i) {
                    self.set_inline_agent_target(super::inline_agent::InlineAgentTarget::Custom(
                        agent.name.clone(),
                    ));
                }
            }
            MenuCommand::NewAgentTab(i) => {
                if let Some(&kind) = crate::agent::AgentKind::ALL.get(i) {
                    self.open_new_agent_tab(kind);
                }
            }
            MenuCommand::NewCustomAgentTab(i) => {
                if let Some(agent) = self.prefs_state.prefs.custom_agents.get(i).cloned() {
                    self.open_new_custom_agent_tab(&agent);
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
            MenuCommand::ConnectSshHost(i) => {
                if let Some(host) = ordered_ssh_hosts(
                    &self.tabs_state.search_state.shared_history.recent_ssh_targets,
                )
                .into_iter()
                .nth(i)
                {
                    self.connect_ssh_host(host);
                }
            }
            MenuCommand::ConnectDockerContainer(i) => {
                if let Some(c) = connect_sources::cached_snapshot().docker_containers.get(i) {
                    self.connect_docker_container(&c.name);
                }
            }
            MenuCommand::ConnectHcNew => self.connect_hc_new(),
            MenuCommand::ConnectHcLive(i) => {
                if let Some(item) = connect_sources::cached_snapshot().hc_live.get(i) {
                    self.connect_hc_live(&item.address);
                }
            }
            MenuCommand::ConnectHcMachine(i) => {
                if let Some(m) = connect_sources::cached_snapshot().hc_machines.get(i) {
                    self.connect_hc_machine(&m.name);
                }
            }
            MenuCommand::PickSearchHistory(i) => self.pick_search_history(i),
            MenuCommand::ClearSearchHistory => self.clear_search_history(),
            MenuCommand::ToggleFullScreen => {
                if let Some(window) = &self.window_host.window {
                    let next = if window.fullscreen().is_some() {
                        None
                    } else {
                        Some(winit::window::Fullscreen::Borderless(None))
                    };
                    window.set_fullscreen(next);
                    let fullscreen = window.fullscreen().is_some();
                    if fullscreen != self.window_host.window_geometry.last_fullscreen {
                        self.window_host.window_geometry.last_fullscreen = fullscreen;
                        self.mark_state_dirty();
                    }
                }
            }
            MenuCommand::MinimizeWindow => {
                if let Some(window) = &self.window_host.window {
                    window.set_minimized(true);
                }
            }
            MenuCommand::ToggleMaximizeWindow => {
                if let Some(window) = &self.window_host.window {
                    window.set_maximized(!window.is_maximized());
                }
            }
            MenuCommand::Quit => self.window_host.shell.quit(),
        }
    }

    /// 记录最近连接的远程主机名（SSH / Herdr 机器）并跨窗口同步落盘。
    pub(super) fn record_recent_remote(&mut self, host: &str) {
        if state::remember_recent_in(&mut self.tabs_state.search_state.shared_history.recent_remotes, host, state::MAX_RECENT_REMOTES) {
            self.notify_settings_changed();
        }
    }

    /// 记录最近连接的交互式 SSH 目标（同步更新 `recent_ssh_targets` 与 `recent_remotes`）。
    pub(super) fn record_recent_ssh(&mut self, target: &str) {
        let shared = &mut self.tabs_state.search_state.shared_history;
        let a = state::remember_recent_in(&mut shared.recent_ssh_targets, target, state::MAX_RECENT_REMOTES);
        let b = state::remember_recent_in(&mut shared.recent_remotes, target, state::MAX_RECENT_REMOTES);
        if a || b {
            self.notify_settings_changed();
        }
    }

    /// 在新标签中连接到指定的 SSH 主机或规范化 `ssh://` 目标。
    pub(super) fn connect_ssh_host(&mut self, host: String) {
        self.record_recent_ssh(&host);
        if host
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("ssh://"))
            && let Some(spec) = parse_ssh_url_spec(&host)
        {
            self.new_tab_with_ssh(spec.ssh_args, spec.host_name);
            return;
        }
        let display_host = host
            .rsplit_once('@')
            .map_or(host.as_str(), |(_, h)| h)
            .to_owned();
        self.new_tab_with_ssh(vec!["--".to_owned(), host], display_host);
    }

    /// 在新标签中进入指定运行中 Docker 容器的交互式 Shell。
    pub(super) fn connect_docker_container(&mut self, container_name: &str) {
        self.record_recent_remote(container_name);
        let snap = connect_sources::cached_snapshot();
        let cmd = connect_sources::docker_exec_command(snap.docker_bin.as_deref(), container_name);
        self.new_tab_with_shell(Vec::new(), Some(cmd));
    }

    /// 在新标签中新建并附加本地 `hc` 终端。
    pub(super) fn connect_hc_new(&mut self) {
        let snap = connect_sources::cached_snapshot();
        let cmd = connect_sources::hc_new_command(snap.hc_bin.as_deref());
        self.new_tab_with_shell(Vec::new(), Some(cmd));
    }

    /// 在新标签中附加到指定运行中 `hc` 终端。
    pub(super) fn connect_hc_live(&mut self, address: &str) {
        if let Some(host) = address.split('/').next().filter(|s| !s.is_empty()) {
            self.record_recent_remote(host);
        }
        let snap = connect_sources::cached_snapshot();
        let cmd = connect_sources::hc_attach_command(snap.hc_bin.as_deref(), address);
        self.new_tab_with_shell(Vec::new(), Some(cmd));
    }

    /// 在新标签中于指定 `hc` 远程机器新建终端并附加。
    pub(super) fn connect_hc_machine(&mut self, machine: &str) {
        self.record_recent_remote(machine);
        let snap = connect_sources::cached_snapshot();
        let cmd = connect_sources::hc_machine_command(snap.hc_bin.as_deref(), machine);
        self.new_tab_with_shell(Vec::new(), Some(cmd));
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

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(super) fn choose_start_folder(&mut self) {
        if self.window_host.platform_state.portal_parent.is_some() {
            return;
        }
        let current = self
            .config
            .terminal_start_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let (parent_handle, guard) =
            crate::portal::ParentWindow::prepare(self.window_host.window.as_deref());
        self.window_host.platform_state.portal_parent = Some(guard);
        let shell = self.window_host.shell.clone();
        let title = tr("选择启动目录", "Choose Start Folder");
        crate::portal::choose(
            crate::portal::Choose::Open {
                directory: true,
                dir: current.as_deref(),
                types: None,
            },
            title,
            parent_handle,
            move |result| {
                shell.notify_start_folder_picked(result.ok().flatten());
            },
        );
    }

    #[cfg(all(not(unix), not(target_os = "macos")))]
    pub(super) fn choose_start_folder(&mut self) {}

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn apply_picked_start_folder(&mut self, path: Option<PathBuf>) {
        #[cfg(unix)]
        {
            self.window_host.platform_state.portal_parent = None;
        }
        if let Some(path) = path {
            self.config.terminal_start_folder = Some(path.to_string_lossy().into_owned());
            self.save_config();
        }
    }

    /// 在界面逻辑坐标 `(x, y)` 左对齐弹出菜单：macOS 走原生 `NSMenu`，其他平台走窗口内自绘 `PopupMenu`。
    pub(super) fn popup_menu_at(
        &mut self,
        x: f32,
        y: f32,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.popup_menu_placed(x, y, false, 0.0, false, entries);
    }

    /// 在右侧控件 `rect` 下方右对齐弹出下拉菜单（对齐 Winc 设置项下拉菜单：最小宽度等于控件宽度，超出时向左展开）。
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
            false,
            entries,
        );
    }

    fn popup_menu_placed(
        &mut self,
        x: f32,
        y: f32,
        right_aligned: bool,
        min_width: f32,
        is_app_menu: bool,
        entries: &[crate::menu::PopupEntry],
    ) {
        self.dismiss_tooltip();
        self.dismiss_popover(false);
        #[cfg(target_os = "macos")]
        {
            let _ = is_app_menu;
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
            if self.tabs_state.header_state.hover_state.hover.take().is_some()
                || self.settings.hover.take().is_some()
            {
                self.request_redraw();
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.window_host.popup_menu = Some(Box::new(super::popup_menu::PopupMenu::from_entries(
                entries,
                &self.prefs_state.shortcuts,
                (x, y),
                right_aligned,
                min_width,
                is_app_menu,
            )));
            self.update_cursor_icon();
            self.request_redraw();
        }
    }

    /// 点击顶栏「菜单」按钮时弹出与 macOS 顶部菜单栏结构一致的 Tinc 完整应用菜单。
    #[cfg(not(target_os = "macos"))]
    pub(super) fn toggle_app_menu(&mut self) {
        if self
            .window_host
            .popup_menu
            .as_ref()
            .is_some_and(|p| p.is_app_menu)
        {
            self.dismiss_popup();
            return;
        }
        if !self.window_host.flags.is_settings_window
            && !self.settings.open
            && (!self.runtime_caches.probes.connect_probed || !connect_sources::is_cached_fresh())
        {
            self.runtime_caches.probes.pending_connect_menu =
                Some(super::ui_state::PendingConnectPopup::AppMenu);
            self.window_host.shell.request_connect_probe();
            self.request_redraw();
            return;
        }
        self.open_app_menu();
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn open_app_menu(&mut self) {
        let anchor = if self.window_host.flags.is_settings_window {
            self.settings
                .rect_of(settings::Hit::WinControl(crate::linux_chrome::WindowControl::Menu))
        } else {
            self.tabs_state
                .header_state
                .header_hits
                .iter()
                .find(|(_, hit)| {
                    *hit == HeaderHit::WinControl(crate::linux_chrome::WindowControl::Menu)
                })
                .map(|&(rect, _)| rect)
        };
        let win_w = self.window_host.window_geometry.window_size.0;
        let (x, y, right_aligned) = if let Some(rect) = anchor {
            let on_right = rect.x + rect.w / 2.0 > win_w / 2.0;
            let x = if on_right { rect.right() } else { rect.x };
            (x, rect.bottom() + MENU_GAP, on_right)
        } else {
            ((win_w - 8.0).max(8.0), HEADER_HEIGHT + MENU_GAP, true)
        };
        let entries = self.build_app_menu_entries();
        self.popup_menu_placed(x, y, right_aligned, 180.0, true, &entries);
    }

    /// 构造非 macOS 顶栏应用菜单（Shell / 编辑 / 视图 / 窗口 / 帮助，底部直放设置、检查更新、更新日志、关于与退出）。
    #[cfg(not(target_os = "macos"))]
    fn build_app_menu_entries(&self) -> Vec<crate::menu::PopupEntry> {
        use crate::menu::PopupEntry;

        let is_settings = self.window_host.flags.is_settings_window;
        let in_terminal = !is_settings && !self.settings.open;
        let is_fullscreen = self
            .window_host
            .window
            .as_ref()
            .is_some_and(|w| w.fullscreen().is_some());
        let is_maximized = self
            .window_host
            .window
            .as_ref()
            .is_some_and(|w| w.is_maximized());

        let mut shell_items = vec![
            PopupEntry::item(tr("新建标签", "New Tab"), MenuCommand::NewTab, in_terminal),
            PopupEntry::item(tr("新建窗口", "New Window"), MenuCommand::NewWindow, true),
        ];
        if in_terminal {
            let remote_submenus = build_remote_terminal_submenus(
                &self.tabs_state.search_state.shared_history.recent_ssh_targets,
            );
            if !remote_submenus.is_empty() {
                shell_items.push(PopupEntry::Separator);
                shell_items.extend(remote_submenus);
            }
        }
        shell_items.extend([
            PopupEntry::Separator,
            PopupEntry::item(
                tr("向右拆分", "Split Right"),
                MenuCommand::SplitRight,
                in_terminal,
            ),
            PopupEntry::item(
                tr("向下拆分", "Split Down"),
                MenuCommand::SplitDown,
                in_terminal,
            ),
            PopupEntry::Separator,
            PopupEntry::item(
                tr("广播输入到所有窗格", "Broadcast Input to All Panes"),
                MenuCommand::ToggleBroadcastInput,
                in_terminal,
            ),
            PopupEntry::item(
                tr("锁定 / 解锁当前窗格", "Lock / Unlock Current Pane"),
                MenuCommand::ToggleLockPane,
                in_terminal,
            )
            .with_subtitle(tr("防止外部写入", "Prevent external writes")),
            PopupEntry::item(
                tr("发送选区 / 命令给 Agent", "Send Selection / Command to Agent"),
                MenuCommand::SendToAgent,
                in_terminal,
            ),
            PopupEntry::Separator,
            PopupEntry::item(tr("关闭窗格", "Close Pane"), MenuCommand::ClosePane, true),
            PopupEntry::item(tr("关闭窗口", "Close Window"), MenuCommand::CloseWindow, true),
        ]);
        let shell_menu = PopupEntry::Submenu {
            title: Cow::Borrowed("Shell"),
            items: shell_items,
        };

        let edit_menu = PopupEntry::Submenu {
            title: Cow::Borrowed(tr("编辑", "Edit")),
            items: vec![
                PopupEntry::item(tr("剪切", "Cut"), MenuCommand::Cut, true),
                PopupEntry::item(tr("复制", "Copy"), MenuCommand::Copy, true),
                PopupEntry::item(tr("粘贴", "Paste"), MenuCommand::Paste, true),
                PopupEntry::item(tr("全选", "Select All"), MenuCommand::SelectAll, true),
                PopupEntry::Separator,
                PopupEntry::item(tr("查找…", "Find…"), MenuCommand::Find, in_terminal),
                PopupEntry::item(
                    tr("全局查找…", "Global Find…"),
                    MenuCommand::GlobalFind,
                    in_terminal,
                ),
                PopupEntry::item(tr("清屏", "Clear"), MenuCommand::Clear, in_terminal),
            ],
        };

        let switch_pane_menu = PopupEntry::Submenu {
            title: Cow::Borrowed(tr("切换窗格", "Switch Pane")),
            items: vec![
                PopupEntry::item(
                    tr("上一个窗格", "Previous Pane"),
                    MenuCommand::PrevPane,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("下一个窗格", "Next Pane"),
                    MenuCommand::NextPane,
                    in_terminal,
                ),
                PopupEntry::Separator,
                PopupEntry::item(
                    tr("切换到左侧窗格", "Focus Left Pane"),
                    MenuCommand::FocusPaneLeft,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("切换到右侧窗格", "Focus Right Pane"),
                    MenuCommand::FocusPaneRight,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("切换到上方窗格", "Focus Upper Pane"),
                    MenuCommand::FocusPaneUp,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("切换到下方窗格", "Focus Lower Pane"),
                    MenuCommand::FocusPaneDown,
                    in_terminal,
                ),
            ],
        };

        let view_menu = PopupEntry::Submenu {
            title: Cow::Borrowed(tr("视图", "View")),
            items: vec![
                PopupEntry::item(
                    tr("显示命令面板…", "Show Command Palette…"),
                    MenuCommand::ShowCommands,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("快速切换目录…", "Quick Open Directory…"),
                    MenuCommand::QuickOpenDir,
                    in_terminal,
                ),
                PopupEntry::Separator,
                PopupEntry::item(
                    tr("Agent 面板", "Agent Panel"),
                    MenuCommand::ToggleAgentPanel,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("跳到需要关注的终端", "Jump to Terminal Needing Attention"),
                    MenuCommand::NextAttention,
                    in_terminal,
                ),
                PopupEntry::Separator,
                PopupEntry::item(
                    tr("上一个标签", "Previous Tab"),
                    MenuCommand::PrevTab,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("下一个标签", "Next Tab"),
                    MenuCommand::NextTab,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("放大 / 还原当前窗格", "Zoom / Restore Current Pane"),
                    MenuCommand::ToggleZoomPane,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("均分窗格", "Equalize Panes"),
                    MenuCommand::EqualizeSplits,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("与下一窗格互换位置", "Swap with Next Pane"),
                    MenuCommand::SwapPaneNext,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("拆出为独立标签", "Detach Pane to New Tab"),
                    MenuCommand::DetachPane,
                    in_terminal,
                ),
                switch_pane_menu,
                PopupEntry::Separator,
                PopupEntry::item(
                    tr("上一个命令", "Previous Command"),
                    MenuCommand::PrevBlock,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("下一个命令", "Next Command"),
                    MenuCommand::NextBlock,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("折叠输出", "Fold Output"),
                    MenuCommand::FoldOutput,
                    in_terminal,
                ),
                PopupEntry::item(
                    tr("展开输出", "Unfold Output"),
                    MenuCommand::UnfoldOutput,
                    in_terminal,
                ),
                PopupEntry::Separator,
                PopupEntry::item(tr("放大", "Zoom In"), MenuCommand::ZoomIn, true),
                PopupEntry::item(tr("缩小", "Zoom Out"), MenuCommand::ZoomOut, true),
                PopupEntry::item(tr("实际大小", "Actual Size"), MenuCommand::ZoomReset, true),
            ],
        };

        let window_menu = PopupEntry::Submenu {
            title: Cow::Borrowed(tr("窗口", "Window")),
            items: vec![
                PopupEntry::item(
                    if is_fullscreen {
                        tr("退出全屏幕", "Exit Full Screen")
                    } else {
                        tr("进入全屏幕", "Enter Full Screen")
                    },
                    MenuCommand::ToggleFullScreen,
                    true,
                ),
                PopupEntry::item(tr("最小化", "Minimize"), MenuCommand::MinimizeWindow, true),
                PopupEntry::item(
                    if is_maximized {
                        tr("还原窗口", "Restore")
                    } else {
                        tr("最大化", "Maximize")
                    },
                    MenuCommand::ToggleMaximizeWindow,
                    true,
                ),
            ],
        };

        let help_menu = PopupEntry::Submenu {
            title: Cow::Borrowed(tr("帮助", "Help")),
            items: vec![
                PopupEntry::item(tr("快捷键", "Keyboard Shortcuts…"), MenuCommand::Shortcuts, true),
                PopupEntry::item(tr("使用手册", "User Guide"), MenuCommand::CliManual, true),
                PopupEntry::item(tr("项目主页", "Project Homepage"), MenuCommand::OpenGitHub, true),
            ],
        };

        vec![
            shell_menu,
            edit_menu,
            view_menu,
            window_menu,
            help_menu,
            PopupEntry::Separator,
            PopupEntry::item(tr("设置…", "Settings…"), MenuCommand::Settings, true),
            PopupEntry::item(
                tr("检查更新…", "Check for Updates…"),
                MenuCommand::CheckForUpdates,
                true,
            ),
            PopupEntry::item(tr("更新日志", "Release Notes"), MenuCommand::ReleaseNotes, true),
            PopupEntry::item(tr("关于 Tinc", "About Tinc"), MenuCommand::About, true),
            PopupEntry::Separator,
            PopupEntry::item(tr("退出 Tinc", "Quit Tinc"), MenuCommand::Quit, true),
        ]
    }

    pub(super) fn show_ui_font_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::UiFontMenu) else {
            return;
        };
        let entries = settings::ui_font_menu_entries(self.config.ui_font.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    pub(super) fn show_term_font_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::TermFontMenu) else {
            return;
        };
        let entries = settings::term_font_menu_entries(self.config.terminal_font.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    pub(super) fn show_default_shell_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::DefaultShellMenu) else {
            return;
        };
        let shells = self.effective_shells();
        let entries =
            settings::default_shell_menu_entries(&shells, self.config.terminal_shell.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    pub(super) fn show_start_folder_menu(&mut self) {
        let Some(rect) = self.settings.rect_of(settings::Hit::StartFolderMenu) else {
            return;
        };
        let entries =
            settings::start_folder_menu_entries(self.config.terminal_start_folder.as_deref());
        self.popup_menu_below_right(rect, &entries);
    }

    /// 在当前活动目录新建一个直接运行指定 Agent 交互式 TUI 的终端标签。
    pub(super) fn open_new_agent_tab(&mut self, kind: crate::agent::AgentKind) {
        let shell = crate::agent::resolve_agent_tui_shell(
            kind,
            self.config.terminal_shell.as_deref(),
        );
        self.new_tab_with_shell(self.active_cwd(), Some(shell));
    }

    /// 在当前活动目录新建一个运行用户自定义 CLI / ACP Agent 的终端标签。
    pub(super) fn open_new_custom_agent_tab(&mut self, agent: &settings::prefs::CustomAgentConfig) {
        let shell = crate::agent::resolve_custom_agent_tui_shell(
            agent,
            self.config.terminal_shell.as_deref(),
        );
        self.new_tab_with_shell(self.active_cwd(), Some(shell));
    }

    /// 点击行内快捷指令的 Agent 图标时，在图标下方弹出与设置页同款的 Agent 选择菜单（含可用自定义 Agent）。
    pub(super) fn show_inline_agent_menu(&mut self, rect: Rect) {
        let Some((pane_id, is_remote, current)) = self
            .tabs_state
            .agent_panel
            .inline_agent
            .active
            .as_ref()
            .map(|p| (p.pane_id, p.is_remote, p.target_agent.clone()))
        else {
            return;
        };
        if !is_remote {
            self.ensure_installed_agents_probed();
        }
        let mut entries = settings::agent_menu_entries(
            self.inline_agent_target_mask(),
            current
                .as_ref()
                .and_then(super::inline_agent::InlineAgentTarget::builtin),
            MenuCommand::InlineAgentTarget,
        );
        let custom_indices = self.available_inline_custom_agent_indices(pane_id, is_remote);
        if !custom_indices.is_empty() {
            if !entries.is_empty() {
                entries.push(crate::menu::PopupEntry::Separator);
            }
            for idx in custom_indices {
                let agent = &self.prefs_state.prefs.custom_agents[idx];
                let checked = matches!(
                    &current,
                    Some(super::inline_agent::InlineAgentTarget::Custom(name))
                        if name.eq_ignore_ascii_case(&agent.name)
                );
                entries.push(
                    crate::menu::PopupEntry::checked(
                        agent.name.clone(),
                        MenuCommand::InlineCustomAgentTarget(idx),
                        true,
                        checked,
                    )
                    .with_custom_agent_icon(agent.name.clone()),
                );
            }
        }
        if !entries.is_empty() {
            self.popup_menu_at(rect.x, rect.bottom() + MENU_BELOW_OFFSET, &entries);
        }
    }

    /// 未检测到本机可用 AI Agent 时的统一提示。
    pub(super) fn notify_no_installed_agent(&mut self) {
        self.show_notice_level(
            super::NoticeLevel::Info,
            tr("未检测到已安装的 AI Agent", "No installed AI Agents detected").to_owned(),
        );
    }

    /// 点击顶栏「新建 Agent 终端」按钮时，复用同款 Agent 菜单选择已安装且支持交互式 TUI 的 Agent（含自定义 Agent）并新建终端运行。
    pub(super) fn show_new_agent_tab_menu(&mut self, rect: Rect) {
        if !self.runtime_caches.probes.agents_probed {
            self.runtime_caches.probes.pending_new_agent_tab_menu = Some(rect);
            self.ensure_installed_agents_probed();
            return;
        }
        let tui_mask = self.effective_installed_agents_mask();
        let mut entries = settings::agent_menu_entries(tui_mask, None, MenuCommand::NewAgentTab);
        if !self.prefs_state.prefs.custom_agents.is_empty() {
            if !entries.is_empty() {
                entries.push(crate::menu::PopupEntry::Separator);
            }
            for (idx, agent) in self.prefs_state.prefs.custom_agents.iter().enumerate() {
                entries.push(
                    crate::menu::PopupEntry::item(
                        agent.name.clone(),
                        MenuCommand::NewCustomAgentTab(idx),
                        true,
                    )
                    .with_custom_agent_icon(agent.name.clone()),
                );
            }
        }
        if entries.is_empty() {
            entries.push(crate::menu::PopupEntry::item(
                tr("未检测到 Agent", "No agents detected"),
                MenuCommand::NewTab,
                false,
            ));
        }
        self.popup_menu_below_right(rect, &entries);
    }

    pub(super) fn show_setting_menu(&mut self, key: settings::SettingKey) {
        let Some(rect) = self.settings.rect_of(settings::Hit::SettingMenu(key)) else {
            return;
        };
        self.settings.active_popup_key = Some(key);
        let entries = settings::setting_menu_entries(key, &self.config, &self.prefs_state.prefs);
        self.popup_menu_below_right(rect, &entries);
    }

    fn build_connect_menu_entries(&self) -> Vec<crate::menu::PopupEntry> {
        use crate::menu::PopupEntry;
        let mut entries = build_remote_terminal_submenus(
            &self.tabs_state.search_state.shared_history.recent_ssh_targets,
        );
        if entries.is_empty() {
            entries.push(PopupEntry::item(
                tr("未找到可用的 SSH / Docker / Herdr 目标", "No SSH, Docker, or Herdr targets found"),
                MenuCommand::NewTab,
                false,
            ));
        }
        entries
    }

    pub(super) fn show_connect_menu(&mut self, rect: Rect) {
        if !self.runtime_caches.probes.connect_probed || !connect_sources::is_cached_fresh() {
            self.runtime_caches.probes.pending_connect_menu =
                Some(super::ui_state::PendingConnectPopup::Header(rect));
            self.window_host.shell.request_connect_probe();
            self.request_redraw();
            return;
        }
        let entries = self.build_connect_menu_entries();
        self.popup_menu_below_right(rect, &entries);
    }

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

    pub(super) fn show_tab_bar_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        if !self.runtime_caches.probes.shells_probed {
            self.runtime_caches.probes.shells = terminal::detect_local_shells();
            self.runtime_caches.probes.shells_probed = true;
        }
        if !self.runtime_caches.probes.connect_probed || !connect_sources::is_cached_fresh() {
            self.runtime_caches.probes.pending_connect_menu =
                Some(super::ui_state::PendingConnectPopup::TabBar(x, y));
            self.window_host.shell.request_connect_probe();
            self.request_redraw();
            return;
        }
        let can_reopen = !self.tabs_state.session_lifecycle.closed_tabs.is_empty();

        let mut entries = vec![PopupEntry::item(
            tr("新建标签", "New Tab"),
            MenuCommand::NewTab,
            true,
        )];
        let shells = self.effective_shells();
        if shells.len() > 1 {
            let shell_items = shells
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

        let remote_submenus = build_remote_terminal_submenus(
            &self.tabs_state.search_state.shared_history.recent_ssh_targets,
        );
        if !remote_submenus.is_empty() {
            entries.push(PopupEntry::Separator);
            entries.extend(remote_submenus);
        }

        self.popup_menu_at(x, y, &entries);
    }

    pub(super) fn show_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        self.tabs_state.header_state.hover_state.context_menu_link = None;
        if self.tabs_state.search_state.command_palette.is_some() {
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
        let context_link = self.link_at_for_context_menu(x, y);
        if let Some(link) = context_link.as_ref() {
            self.tabs_state.header_state.hover_state.context_menu_link = Some(link.target.clone());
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
        let mut entries: Vec<PopupEntry> = Vec::new();
        if let Some(link) = context_link.as_ref() {
            let is_url = matches!(link.target, LinkTarget::Url(_));
            entries.push(PopupEntry::item(
                if is_url { tr("打开链接", "Open Link") } else { tr("打开文件", "Open File") },
                MenuCommand::OpenLink,
                true,
            ));
            entries.push(PopupEntry::item(
                if is_url { tr("复制链接地址", "Copy Link Address") } else { tr("复制路径", "Copy Path") },
                MenuCommand::CopyLink,
                true,
            ));
            entries.push(PopupEntry::Separator);
        }
        entries.extend([
            PopupEntry::item(tr("复制", "Copy"), MenuCommand::Copy, has_selection),
            PopupEntry::item(tr("粘贴", "Paste"), MenuCommand::Paste, true),
            PopupEntry::item(tr("全选", "Select All"), MenuCommand::SelectAll, true),
        ]);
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
                tr("发送给 Agent", "Send to Agent"),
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
}

/// 将本机 `~/.ssh/config` 主机与历史交互式 SSH 目标合并去重，并按最近连接置顶排序（与 `ConnectSshHost(i)` 下标严格一致）。
pub(crate) fn merge_ssh_hosts(
    mut config_hosts: Vec<String>,
    recent_ssh: &[String],
) -> (Vec<String>, usize) {
    for target in recent_ssh {
        let valid = !target.is_empty()
            && !target.starts_with('-')
            && !target.chars().any(|c| c.is_whitespace() || c.is_control());
        if valid && !config_hosts.iter().any(|h| h == target) {
            config_hosts.push(target.clone());
        }
    }
    let recent_count = state::order_with_recents(&mut config_hosts, String::as_str, recent_ssh);
    (config_hosts, recent_count)
}

/// 按最近连接置顶 + 字母排序返回合并后的 SSH 主机列表（与 `ConnectSshHost(i)` 下标严格一致）。
pub(crate) fn ordered_ssh_hosts(recent_ssh: &[String]) -> Vec<String> {
    merge_ssh_hosts(local_ssh_hosts_cached(), recent_ssh).0
}

fn item_with_opt_sub(
    title: String,
    subtitle: &str,
    cmd: MenuCommand,
) -> crate::menu::PopupEntry {
    let item = crate::menu::PopupEntry::item(title, cmd, true);
    if subtitle.is_empty() {
        item
    } else {
        item.with_subtitle(subtitle.to_owned())
    }
}

fn build_docker_submenu(
    snap: &connect_sources::ConnectSourcesSnapshot,
) -> Option<crate::menu::PopupEntry> {
    if snap.docker_containers.is_empty() {
        return None;
    }
    let items = snap
        .docker_containers
        .iter()
        .enumerate()
        .map(|(i, c)| {
            item_with_opt_sub(c.name.clone(), &c.image, MenuCommand::ConnectDockerContainer(i))
        })
        .collect();
    Some(crate::menu::PopupEntry::Submenu {
        title: Cow::Borrowed(tr("连接到 Docker", "Connect to Docker")),
        items,
    })
}

fn build_herdr_submenu(
    snap: &connect_sources::ConnectSourcesSnapshot,
) -> Option<crate::menu::PopupEntry> {
    snap.hc_bin.as_ref()?;
    let mut items = vec![crate::menu::PopupEntry::item(
        tr("新建 Herdr 终端", "New Herdr Terminal"),
        MenuCommand::ConnectHcNew,
        true,
    )];
    if !snap.hc_live.is_empty() {
        items.push(crate::menu::PopupEntry::Separator);
        items.extend(snap.hc_live.iter().enumerate().map(|(i, live)| {
            item_with_opt_sub(live.address.clone(), &live.cwd, MenuCommand::ConnectHcLive(i))
        }));
    }
    if !snap.hc_machines.is_empty() {
        items.push(crate::menu::PopupEntry::Separator);
        items.extend(snap.hc_machines.iter().enumerate().map(|(i, m)| {
            item_with_opt_sub(m.name.clone(), &m.target, MenuCommand::ConnectHcMachine(i))
        }));
    }
    Some(crate::menu::PopupEntry::Submenu {
        title: Cow::Borrowed(tr("连接到 Herdr", "Connect to Herdr")),
        items,
    })
}

fn build_remote_terminal_submenus_from_parts(
    ssh_hosts: Vec<String>,
    recent_ssh: &[String],
    snap: &connect_sources::ConnectSourcesSnapshot,
) -> Vec<crate::menu::PopupEntry> {
    let mut submenus = Vec::with_capacity(3);
    let (hosts, recent_count) = merge_ssh_hosts(ssh_hosts, recent_ssh);
    if !hosts.is_empty() {
        let mut items = Vec::with_capacity(hosts.len() + usize::from(recent_count > 0));
        for (i, host) in hosts.into_iter().enumerate() {
            if recent_count > 0 && i == recent_count {
                items.push(crate::menu::PopupEntry::Separator);
            }
            items.push(crate::menu::PopupEntry::item(
                host,
                MenuCommand::ConnectSshHost(i),
                true,
            ));
        }
        submenus.push(crate::menu::PopupEntry::Submenu {
            title: Cow::Borrowed(tr("连接到 SSH", "Connect to SSH")),
            items,
        });
    }
    if let Some(docker) = build_docker_submenu(snap) {
        submenus.push(docker);
    }
    if let Some(herdr) = build_herdr_submenu(snap) {
        submenus.push(herdr);
    }
    submenus
}

/// 构造当前可用的 `SSH` / `Docker` / `Herdr` 远程终端子菜单列表（仅包含存在可用目标的类别）。
pub(crate) fn build_remote_terminal_submenus(recent_ssh: &[String]) -> Vec<crate::menu::PopupEntry> {
    let ssh_hosts = local_ssh_hosts_cached();
    let snap = connect_sources::cached_snapshot();
    build_remote_terminal_submenus_from_parts(ssh_hosts, recent_ssh, &snap)
}

#[cfg(test)]
mod remote_menu_tests {
    use super::*;
    use crate::menu::PopupEntry;
    use std::path::PathBuf;

    fn submenu_titles(entries: &[PopupEntry]) -> Vec<&str> {
        entries
            .iter()
            .filter_map(|e| match e {
                PopupEntry::Submenu { title, .. } => Some(title.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn remote_terminal_submenus_include_only_available_categories_and_pin_recent_ssh() {
        let empty = connect_sources::ConnectSourcesSnapshot::default();
        assert!(build_remote_terminal_submenus_from_parts(Vec::new(), &[], &empty).is_empty());

        let mut partial = connect_sources::ConnectSourcesSnapshot::default();
        partial.docker_containers.push(connect_sources::DockerContainer {
            name: "web".to_owned(),
            image: "nginx:alpine".to_owned(),
        });
        let partial_entries = build_remote_terminal_submenus_from_parts(Vec::new(), &[], &partial);
        assert_eq!(
            submenu_titles(&partial_entries),
            vec![tr("连接到 Docker", "Connect to Docker")]
        );

        let mut full = partial;
        full.hc_bin = Some(PathBuf::from("/usr/local/bin/hc"));
        let full_entries = build_remote_terminal_submenus_from_parts(
            vec!["alpha".to_owned(), "prod".to_owned(), "beta".to_owned()],
            &["prod".to_owned()],
            &full,
        );
        assert_eq!(
            submenu_titles(&full_entries),
            vec![
                tr("连接到 SSH", "Connect to SSH"),
                tr("连接到 Docker", "Connect to Docker"),
                tr("连接到 Herdr", "Connect to Herdr"),
            ]
        );
        match &full_entries[0] {
            PopupEntry::Submenu { title, items } => {
                assert_eq!(title, tr("连接到 SSH", "Connect to SSH"));
                assert_eq!(items.len(), 4);
                assert!(matches!(
                    &items[0],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(0), .. } if title == "prod"
                ));
                assert!(matches!(&items[1], PopupEntry::Separator));
                assert!(matches!(
                    &items[2],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(1), .. } if title == "alpha"
                ));
                assert!(matches!(
                    &items[3],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(2), .. } if title == "beta"
                ));
            }
            _ => panic!("expected SSH submenu"),
        }

        // 不在 `~/.ssh/config` 中的手动 SSH 目标同样合并进「连接到 SSH」并置顶在分隔线之上
        let merged = build_remote_terminal_submenus_from_parts(
            vec!["alpha".to_owned(), "beta".to_owned()],
            &[
                "deploy@10.0.0.8".to_owned(),
                "ssh://root@10.0.0.9:2222".to_owned(),
            ],
            &empty,
        );
        assert_eq!(
            submenu_titles(&merged),
            vec![tr("连接到 SSH", "Connect to SSH")]
        );
        match &merged[0] {
            PopupEntry::Submenu { items, .. } => {
                assert_eq!(items.len(), 5);
                assert!(matches!(
                    &items[0],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(0), .. } if title == "deploy@10.0.0.8"
                ));
                assert!(matches!(
                    &items[1],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(1), .. } if title == "ssh://root@10.0.0.9:2222"
                ));
                assert!(matches!(&items[2], PopupEntry::Separator));
                assert!(matches!(
                    &items[3],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(2), .. } if title == "alpha"
                ));
                assert!(matches!(
                    &items[4],
                    PopupEntry::Item { title, command: MenuCommand::ConnectSshHost(3), .. } if title == "beta"
                ));
            }
            _ => panic!("expected SSH submenu"),
        }
    }
}
