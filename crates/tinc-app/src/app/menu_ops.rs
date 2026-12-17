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
        if self.confirm.is_some() {
            return;
        }
        match cmd {
            MenuCommand::Settings => {
                if self.is_settings_window || self.settings.open {
                    self.close_settings();
                } else {
                    (self.open_settings_cb)(None);
                }
                self.request_redraw();
            }
            MenuCommand::Shortcuts => {
                (self.open_settings_cb)(Some(settings::Page::Shortcuts));
            }
            MenuCommand::About => {
                (self.open_settings_cb)(Some(settings::Page::About));
            }
            MenuCommand::OpenGitHub => links::open_url(&update::repo_url()),
            MenuCommand::CheckForUpdates => self.start_update_check(true),
            MenuCommand::NewTab => self.new_tab(self.active_cwd()),
            MenuCommand::ReopenClosedTab => self.reopen_closed_tab(),
            MenuCommand::NewTabWithShell(idx) => {
                if let Some(choice) = self.shells.get(idx).cloned() {
                    let cwd = self.active_cwd();
                    self.new_tab_with_shell(cwd, Some((choice.program, choice.args)));
                }
            }
            MenuCommand::NewWindow => (self.open_window)(),
            MenuCommand::SplitRight => self.split_active_tab(),
            MenuCommand::SplitDown => self.split_active_tab_down(),
            MenuCommand::ToggleZoomPane => self.toggle_zoom_pane(),
            MenuCommand::EqualizeSplits => self.equalize_splits(),
            MenuCommand::SwapPaneNext => self.swap_pane_next(),
            MenuCommand::DetachPane => {
                if let Some(tab) = self.tabs.get(self.active) {
                    let pane_id = tab.id;
                    self.detach_pane_to_tab(self.active, pane_id);
                }
            }
            MenuCommand::DuplicateTab(idx) => self.duplicate_tab(idx),
            MenuCommand::ToggleBroadcastInput => self.toggle_broadcast_input(),
            MenuCommand::ToggleQuickTerminal => {}
            MenuCommand::ToggleAgentPanel => self.toggle_agent_panel(),
            MenuCommand::ToggleLockPane => self.toggle_lock_active_pane(),
            MenuCommand::SendToAgent => self.send_to_agent_auto(),
            MenuCommand::ClosePane => {
                if self.is_settings_window {
                    self.close_settings();
                } else {
                    self.close_active_pane();
                }
            }
            MenuCommand::CloseWindow => self.request_close_window(),
            MenuCommand::Cut => match self.focus {
                Focus::SettingsSearch => {
                    let selected = self.settings.search.selected_text().to_owned();
                    if !selected.is_empty() {
                        if let Some(cb) = self.clipboard_mut() {
                            let _ = cb.set_text(&selected);
                        }
                        self.settings.search.insert("");
                        self.settings.scroll = 0.0;
                        self.request_redraw();
                    }
                }
                Focus::SettingsHcPath => {
                    let selected = self.settings.hc_path.selected_text().to_owned();
                    if !selected.is_empty() {
                        if let Some(cb) = self.clipboard_mut() {
                            let _ = cb.set_text(&selected);
                        }
                        self.settings.hc_path.insert("");
                        self.request_redraw();
                    }
                }
                Focus::Rename => {
                    if let Some((_, field)) = self.rename.as_deref_mut() {
                        let selected = field.selected_text().to_owned();
                        if !selected.is_empty() {
                            field.insert("");
                            if let Some(cb) = self.clipboard_mut() {
                                let _ = cb.set_text(&selected);
                            }
                            self.request_redraw();
                        }
                    }
                }
                Focus::Find => {
                    let mut changed = false;
                    if let Some(find) = &mut self.find {
                        let selected = find.field.selected_text().to_owned();
                        if !selected.is_empty() {
                            find.field.insert("");
                            if let Some(cb) = self.clipboard_mut() {
                                let _ = cb.set_text(&selected);
                            }
                            changed = true;
                        }
                    }
                    if changed {
                        self.recompute_find();
                        self.request_redraw();
                    }
                }
                Focus::GlobalFind => {
                    let mut changed = false;
                    if let Some(gf) = &mut self.global_find {
                        let selected = gf.field.selected_text().to_owned();
                        if !selected.is_empty() {
                            gf.field.insert("");
                            if let Some(cb) = self.clipboard_mut() {
                                let _ = cb.set_text(&selected);
                            }
                            changed = true;
                        }
                    }
                    if changed {
                        self.recompute_global_find();
                        self.request_redraw();
                    }
                }
                Focus::AgentPanel | Focus::ShortcutRecord | Focus::Terminal => {}
            },
            MenuCommand::Copy => match self.focus {
                Focus::SettingsSearch => {
                    let selected = self.settings.search.selected_text().to_owned();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
                Focus::SettingsHcPath => {
                    let selected = self.settings.hc_path.selected_text().to_owned();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
                Focus::Rename => {
                    let selected = self
                        .rename
                        .as_deref()
                        .map(|(_, field)| field.selected_text().to_owned())
                        .unwrap_or_default();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
                Focus::Find => {
                    let selected = self
                        .find
                        .as_ref()
                        .map(|find| find.field.selected_text().to_owned())
                        .unwrap_or_default();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
                Focus::GlobalFind => {
                    let selected = self
                        .global_find
                        .as_ref()
                        .map(|gf| gf.field.selected_text().to_owned())
                        .unwrap_or_default();
                    if !selected.is_empty()
                        && let Some(cb) = self.clipboard_mut()
                    {
                        let _ = cb.set_text(&selected);
                    }
                }
                Focus::AgentPanel | Focus::ShortcutRecord => {}
                Focus::Terminal => self.copy_selection(false),
            },
            MenuCommand::Paste => match self.focus {
                Focus::SettingsSearch => {
                    if let Some(text) = self.clipboard_mut().and_then(|cb| cb.get_text().ok()) {
                        self.settings.search.insert(&text);
                        self.settings.scroll = 0.0;
                        self.request_redraw();
                    }
                }
                Focus::SettingsHcPath => {
                    if let Some(text) = self.clipboard_mut().and_then(|cb| cb.get_text().ok()) {
                        self.settings.hc_path.insert(&text);
                        self.request_redraw();
                    }
                }
                Focus::Rename => {
                    let text = self.clipboard_mut().and_then(|cb| cb.get_text().ok());
                    if let (Some((_, field)), Some(text)) = (self.rename.as_deref_mut(), text) {
                        field.insert(&text);
                        self.request_redraw();
                    }
                }
                Focus::Find => {
                    let mut changed = false;
                    let text = self.clipboard_mut().and_then(|cb| cb.get_text().ok());
                    if let (Some(find), Some(text)) = (&mut self.find, text) {
                        find.field.insert(&text);
                        changed = true;
                    }
                    if changed {
                        self.recompute_find();
                        self.request_redraw();
                    }
                }
                Focus::GlobalFind => {
                    let mut changed = false;
                    let text = self.clipboard_mut().and_then(|cb| cb.get_text().ok());
                    if let (Some(gf), Some(text)) = (&mut self.global_find, text) {
                        gf.field.insert(&text);
                        changed = true;
                    }
                    if changed {
                        self.recompute_global_find();
                        self.request_redraw();
                    }
                }
                Focus::AgentPanel | Focus::ShortcutRecord => {}
                Focus::Terminal => self.paste_clipboard(),
            },
            MenuCommand::SelectAll => match self.focus {
                Focus::SettingsSearch => {
                    self.settings.search.select_all();
                    self.request_redraw();
                }
                Focus::SettingsHcPath => {
                    self.settings.hc_path.select_all();
                    self.request_redraw();
                }
                Focus::Rename => {
                    if let Some((_, field)) = self.rename.as_deref_mut() {
                        field.select_all();
                        self.request_redraw();
                    }
                }
                Focus::Find => {
                    if let Some(find) = &mut self.find {
                        find.field.select_all();
                        self.request_redraw();
                    }
                }
                Focus::GlobalFind => {
                    if let Some(gf) = &mut self.global_find {
                        gf.field.select_all();
                        self.request_redraw();
                    }
                }
                Focus::AgentPanel | Focus::ShortcutRecord => {}
                Focus::Terminal => {
                    self.rect_select = None;
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.select_all();
                        self.request_redraw();
                    }
                }
            },
            MenuCommand::Find => self.open_find(),
            MenuCommand::GlobalFind => {
                if self.global_find.is_some() {
                    self.close_global_find();
                } else {
                    self.open_global_find();
                }
            }
            MenuCommand::Clear => {
                if let (Some(client), Some(tab)) = (&self.client, self.tabs.get(self.active)) {
                    client.send(&ToHelper::Clear { tab: tab.id });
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
                if let Some(choice) = self.shells.get(i) {
                    self.config.terminal_shell = Some(settings::format_shell_command(choice));
                    self.save_config();
                }
            }
            MenuCommand::StartFolderDefault => {
                self.config.terminal_start_folder = None;
                self.save_config();
            }
            MenuCommand::StartFolderChoose => self.choose_start_folder(),
            MenuCommand::SettingChoice(idx) => {
                if let Some(key) = self.settings.active_popup_key.take() {
                    match settings::apply_setting_choice(
                        key,
                        idx,
                        &mut self.config,
                        &mut self.prefs,
                    ) {
                        settings::HitEffect::ConfigChanged => self.save_config(),
                        settings::HitEffect::PrefsChanged => {
                            self.schedule_prefs_save();
                            self.refresh_terminal_layout_metrics();
                            self.apply_window_appearance();
                            self.place_traffic_lights();
                            (self.notify_config)();
                            self.request_redraw();
                        }
                        _ => {}
                    }
                }
            }
            MenuCommand::AttachHcMenu => self.open_hc_attach_picker(None),
            MenuCommand::AttachHcTerminal(i) => {
                if let Some(item) = self.hc_live_cache.get(i).cloned() {
                    self.attach_hc_terminal(item.address, item.cwd);
                }
            }
            MenuCommand::CopyHcAddress(i) => self.copy_tab_hc_address(i),
            MenuCommand::RemoteHcMachinesMenu => self.open_hc_machines_picker(None),
            MenuCommand::NewHcTabOnMachine(i) => {
                if let Some(machine) = self.hc_machines_cache.get(i).cloned() {
                    self.new_hc_tab_on_machine(machine.name);
                }
            }
            MenuCommand::ConnectSshHost(i) => {
                if let Some(host) = self.ssh_hosts_cache.get(i).cloned() {
                    self.connect_ssh_host(host);
                }
            }
            MenuCommand::PickSearchHistory(i) => self.pick_search_history(i),
            MenuCommand::ClearSearchHistory => self.clear_search_history(),
        }
    }

    /// 在新标签中连接到本机 `~/.ssh/config` 中的指定 SSH 主机。
    pub(super) fn connect_ssh_host(&mut self, host: String) {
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
        if self.dirty {
            self.redraw();
        }
        let Some(window) = self.window.clone() else {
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
            settings::default_shell_menu_entries(&self.shells, self.config.terminal_shell.as_deref());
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
    pub(super) fn show_setting_menu(&mut self, key: settings::SettingKey) {
        let Some(rect) = self.settings.rect_of(settings::Hit::SettingMenu(key)) else {
            return;
        };
        self.settings.active_popup_key = Some(key);
        let entries = settings::setting_menu_entries(key, &self.config, &self.prefs);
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
        self.ssh_hosts_cache = local_ssh_hosts_cached();
        let mut entries: Vec<PopupEntry> = self
            .ssh_hosts_cache
            .iter()
            .enumerate()
            .map(|(i, host)| PopupEntry::item(host.clone(), MenuCommand::ConnectSshHost(i), true))
            .collect();
        if entries.is_empty() && include_empty_placeholder {
            entries.push(PopupEntry::item(
                tr("未在 ~/.ssh/config 中找到 SSH 主机", "No SSH hosts found in ~/.ssh/config"),
                MenuCommand::NewTab,
                false,
            ));
        }
        if self.hc_available {
            if !entries.is_empty() {
                entries.push(PopupEntry::Separator);
            }
            entries.push(PopupEntry::item(
                tr("附加 herdr-core 终端…", "Attach herdr-core Terminal…"),
                MenuCommand::AttachHcMenu,
                true,
            ));
            entries.push(PopupEntry::item(
                tr("远程 herdr-core 机器…", "Remote herdr-core Machines…"),
                MenuCommand::RemoteHcMachinesMenu,
                true,
            ));
        }
        entries
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_connect_menu(&mut self, x: f32, y: f32) {
        let entries = self.build_connect_menu_entries(true);
        self.popup_menu_right(x, y, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_connect_menu(&mut self, _x: f32, _y: f32) {}

    #[cfg(target_os = "macos")]
    pub(super) fn show_search_history_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        let mut entries: Vec<PopupEntry> = self
            .search_history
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
        self.popup_menu_at(x, y, &entries);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show_search_history_menu(&mut self, _x: f32, _y: f32) {}

    #[cfg(target_os = "macos")]
    fn show_tab_bar_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        let can_reopen = !self.closed_tabs.is_empty();

        let mut entries = vec![PopupEntry::item(
            tr("新建标签", "New Tab"),
            MenuCommand::NewTab,
            true,
        )];
        if self.shells.len() > 1 {
            let shell_items = self
                .shells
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
                title: tr("连接到…", "Connect to…").into(),
                items: connect_items,
            });
        }

        self.popup_menu_at(x, y, &entries);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn show_context_menu(&mut self, x: f32, y: f32) {
        use crate::menu::PopupEntry;
        if self.global_find.is_some() {
            return;
        }
        if let Some(&(_, HeaderHit::Tab(i))) =
            self.header_hits.iter().find(|(r, _)| r.contains(x, y))
        {
            self.activate_tab(i);
            let pinned = self.is_tab_pinned(i);
            let has_other_unpinned = (0..self.tabs.len())
                .any(|j| j != i && !self.is_tab_pinned(j));
            let has_splits = self
                .tabs
                .get(i)
                .is_some_and(|t| t.pane_count() > 1);
            let has_hc_addr = self
                .tabs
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
                // 分屏操作
                PopupEntry::Separator,
                PopupEntry::item(tr("向右拆分", "Split Right"), MenuCommand::SplitRight, true),
                PopupEntry::item(tr("向下拆分", "Split Down"), MenuCommand::SplitDown, true),
                PopupEntry::item(
                    tr("均分窗格", "Equalize Panes"),
                    MenuCommand::EqualizeSplits,
                    has_splits,
                ),
            ];
            if has_hc_addr {
                entries.push(PopupEntry::Separator);
                entries.push(PopupEntry::item(
                    tr("复制 herdr-core 地址", "Copy herdr-core Address"),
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
            if x >= self.tab_area.x
                && x < self.tab_area.right()
                && !self.header_hits.iter().any(|(r, _)| r.contains(x, y))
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
        if let Some(tab) = self.tabs.get(self.active) {
            let rects = self.pane_rects_opt(self.active, tab);
            if let Some(at) = rects.iter().position(|r| r.is_some_and(|r| r.contains(x, y)))
                && at != tab.pane_at()
            {
                self.focus_pane(at);
            }
        }
        let has_selection = self
            .tabs
            .get(self.active)
            .is_some_and(|t| self.has_selection_for(t));
        let block_info = self.point_at(x, y).and_then(|pt| {
            let tab = self.tabs.get(self.active)?;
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
        let pane_count = self.tabs.get(self.active).map_or(0, |t| t.pane_count());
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
