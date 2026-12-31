//! 键盘事件主入口；从 `keyboard.rs` 拆出以缩小单文件规模。

use super::*;
use super::encode::encode_key;

impl TincApp {

    /// 处理键盘事件。
    pub fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        self.tab_number_hints_key(event);
        if self.popup_key(event) {
            return;
        }
        let m = self.pointer.input_state.modifiers;
        let cmd = if cfg!(target_os = "macos") {
            m.super_key()
        } else {
            m.control_key() && m.shift_key()
        };

        if let Some(confirm) = &mut self.window_host.confirm {
            if confirm.manual && confirm.focused == ConfirmHit::Search {
                match event.logical_key {
                    Key::Named(NamedKey::Tab) => {
                        confirm.focused = ConfirmHit::Cancel;
                        self.request_redraw();
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        if confirm.scroll_detail(-38.0) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowDown) => {
                        if confirm.scroll_detail(38.0) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::PageUp) => {
                        if confirm.scroll_detail(-190.0) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::PageDown) => {
                        if confirm.scroll_detail(190.0) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Home) => {
                        let delta = -confirm.detail_max_scroll;
                        if confirm.scroll_detail(delta) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::End) => {
                        let delta = confirm.detail_max_scroll;
                        if confirm.scroll_detail(delta) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowLeft) if confirm.search.text().is_empty() => {
                        let prev = confirm.manual_tab.prev();
                        if confirm.set_manual_tab(prev) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowRight) if confirm.search.text().is_empty() => {
                        let next = confirm.manual_tab.next();
                        if confirm.set_manual_tab(next) {
                            self.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Escape) => self.dismiss_confirm(),
                    _ => {
                        let before = confirm.search.text().to_owned();
                        handle_field_key(&mut confirm.search, event, m, cmd, None);
                        if confirm.search.text() != before {
                            confirm.detail_scroll = 0.0;
                        }
                        self.request_redraw();
                    }
                }
                return;
            }
            match event.logical_key {
                Key::Named(NamedKey::Tab | NamedKey::ArrowLeft | NamedKey::ArrowRight) => {
                    if confirm.manual
                        && matches!(
                            event.logical_key,
                            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight)
                        )
                    {
                        let next = if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft)) {
                            confirm.manual_tab.prev()
                        } else {
                            confirm.manual_tab.next()
                        };
                        if confirm.set_manual_tab(next) {
                            self.request_redraw();
                        }
                        return;
                    }
                    if confirm.manual {
                        confirm.focused = match confirm.focused {
                            ConfirmHit::Search => ConfirmHit::Cancel,
                            ConfirmHit::Cancel | ConfirmHit::Confirm | ConfirmHit::ManualTab(_) => {
                                ConfirmHit::Search
                            }
                        };
                    } else {
                        confirm.focused = match confirm.focused {
                            ConfirmHit::Confirm => ConfirmHit::Cancel,
                            ConfirmHit::Cancel | ConfirmHit::Search | ConfirmHit::ManualTab(_) => {
                                ConfirmHit::Confirm
                            }
                        };
                    }
                    self.request_redraw();
                }
                Key::Named(NamedKey::ArrowUp) => {
                    if confirm.scroll_detail(-38.0) {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::ArrowDown) => {
                    if confirm.scroll_detail(38.0) {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::PageUp) => {
                    if confirm.scroll_detail(-190.0) {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::PageDown) => {
                    if confirm.scroll_detail(190.0) {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::Home) => {
                    let delta = -confirm.detail_max_scroll;
                    if confirm.scroll_detail(delta) {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::End) => {
                    let delta = confirm.detail_max_scroll;
                    if confirm.scroll_detail(delta) {
                        self.request_redraw();
                    }
                }
                Key::Character(ref ch) if confirm.manual => {
                    let tab = match ch.as_str() {
                        "1" => Some(ManualTab::Agent),
                        "2" => Some(ManualTab::Terminal),
                        "3" => Some(ManualTab::Cli),
                        _ => None,
                    };
                    if let Some(tab) = tab
                        && confirm.set_manual_tab(tab)
                    {
                        self.request_redraw();
                    }
                }
                Key::Named(NamedKey::Enter | NamedKey::Space) => match confirm.focused {
                    ConfirmHit::Confirm => self.accept_confirm(),
                    ConfirmHit::Cancel => self.dismiss_confirm(),
                    ConfirmHit::Search | ConfirmHit::ManualTab(_) => {}
                },
                Key::Named(NamedKey::Escape) => self.dismiss_confirm(),
                _ => {}
            }
            return;
        }
        if self.focus == Focus::ShortcutRecord {
            self.on_key_shortcut_record(event);
            return;
        }
        let chord = KeyChord::from_winit(event, m);
        if chord.is_some_and(|c| self.prefs_state.shortcuts.matches(ShortcutAction::OpenSettings, c))
            && !self.terminal_application_priority_yields_action(ShortcutAction::OpenSettings, m)
        {
            if self.window_host.flags.is_settings_window || self.settings.open {
                self.close_settings();
            } else {
                self.window_host.shell.open_settings(None);
            }
            self.request_redraw();
            return;
        }
        if self.settings.open {
            if let Some(c) = chord {
                if self.window_host.flags.is_settings_window
                    && (self.prefs_state.shortcuts.matches(ShortcutAction::ClosePane, c)
                        || self.prefs_state.shortcuts.matches(ShortcutAction::CloseWindow, c))
                {
                    self.close_settings();
                    return;
                }
                if self.prefs_state.shortcuts.matches(ShortcutAction::Find, c) {
                    self.commit_active_settings_field();
                    self.set_focus(Focus::SettingsField(
                        settings::SettingsTextField::Search,
                    ));
                    self.request_redraw();
                    return;
                }
                if let Some(action) = self.prefs_state.shortcuts.lookup(c, ShortcutScope::Window)
                    && matches!(
                        action,
                        ShortcutAction::ZoomIn
                            | ShortcutAction::ZoomOut
                            | ShortcutAction::ZoomReset
                    )
                {
                    self.execute_shortcut_action(action);
                    return;
                }
            }
            // 设置页完整键盘导航：Tab/↑↓ 在可见命中项间循环，Enter/Space 复用鼠标激活路径，
            // PageUp/PageDown 滚动正文；搜索框内 Tab/↓/Enter 可直接进入搜索结果。
            // 文本输入框正在 IME 组字时整体让位给字段/输入法，避免抢走 Tab、方向键或 Enter
            // 并让 `set_focus` 清空尚未提交的 `field_preedit`。
            if self.settings.recorder.is_none()
                && !settings_keyboard_nav_yields_to_ime(self.focus, &self.ime.field_preedit)
            {
                let is_tab = event.logical_key == Key::Named(NamedKey::Tab) && !cmd;
                let is_page_down = event.logical_key == Key::Named(NamedKey::PageDown);
                let is_page_up = event.logical_key == Key::Named(NamedKey::PageUp);
                let in_settings_field = matches!(self.focus, Focus::SettingsField(_));
                if is_tab {
                    let forward = !m.shift_key();
                    let hint = self.settings_field_focus_hit();
                    self.commit_active_settings_field();
                    self.cycle_settings_keyboard_focus(forward, hint);
                    if self.settings.keyboard_hit.is_some() && in_settings_field {
                        self.set_focus(Focus::Terminal);
                    }
                    self.request_redraw();
                    return;
                }
                if self.settings_keyboard_nav_active() {
                    match event.logical_key {
                        Key::Named(NamedKey::ArrowDown) => {
                            self.cycle_settings_keyboard_focus(true, None);
                            self.request_redraw();
                            return;
                        }
                        Key::Named(NamedKey::ArrowUp) => {
                            self.cycle_settings_keyboard_focus(false, None);
                            self.request_redraw();
                            return;
                        }
                        Key::Named(NamedKey::Enter | NamedKey::Space) => {
                            if let Some(hit) = self.settings.keyboard_hit {
                                self.activate_settings_keyboard_focus(hit);
                            }
                            self.request_redraw();
                            return;
                        }
                        Key::Named(NamedKey::Escape) => {
                            self.settings.keyboard_hit = None;
                            self.request_redraw();
                            return;
                        }
                        _ => {}
                    }
                }
                let search_select = self.focus
                    == Focus::SettingsField(settings::SettingsTextField::Search)
                    && self.settings.searching()
                    && matches!(
                        event.logical_key,
                        Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp | NamedKey::Enter)
                    );
                if search_select {
                    let forward = event.logical_key != Key::Named(NamedKey::ArrowUp);
                    self.commit_active_settings_field();
                    self.cycle_settings_keyboard_focus(forward, Some(settings::Hit::Search));
                    if self.settings.keyboard_hit.is_some() {
                        self.set_focus(Focus::Terminal);
                    }
                    self.request_redraw();
                    return;
                }
                if (is_page_down || is_page_up) && !in_settings_field {
                    self.scroll_settings_keyboard_page(is_page_down);
                    self.schedule_scroll_redraw(ScrollRedrawKind::Settings);
                    return;
                }
            }
            if event.logical_key == Key::Named(NamedKey::Escape) {
                if matches!(self.focus, Focus::SettingsField(_))
                    && !self.ime.field_preedit.is_empty()
                {
                    return;
                }
                if let Focus::SettingsField(field_kind) = self.focus {
                    match field_kind {
                        settings::SettingsTextField::AgentExtraArgs => {
                            self.cancel_agent_extra_args_edit();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::TerminalFontFeatures => {
                            self.cancel_terminal_font_features_edit();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::CustomAgentRename => {
                            self.settings.clear_custom_agent_rename();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::StepperValue(_) => {
                            self.settings.clear_stepper_value_edit();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::Search => {}
                    }
                }
                if self.settings.searching() {
                    self.settings.search.set_text("");
                    self.settings.scroll = 0.0;
                } else {
                    self.close_settings();
                }
                self.request_redraw();
                return;
            }
            if let Focus::SettingsField(field_kind) = self.focus {
                if !self.ime.field_preedit.is_empty()
                    && matches!(
                        event.logical_key,
                        Key::Named(
                            NamedKey::Enter | NamedKey::ArrowUp | NamedKey::ArrowDown
                        )
                    )
                {
                    return;
                }
                if event.logical_key == Key::Named(NamedKey::Enter) {
                    match field_kind {
                        settings::SettingsTextField::AgentExtraArgs => {
                            self.commit_agent_extra_args();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::TerminalFontFeatures => {
                            self.commit_terminal_font_features();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::CustomAgentRename => {
                            self.commit_custom_agent_rename();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::StepperValue(_) => {
                            self.commit_stepper_value();
                            self.set_focus(Focus::Terminal);
                            self.request_redraw();
                            return;
                        }
                        settings::SettingsTextField::Search => {}
                    }
                }
                let before_text = self
                    .settings
                    .text_field(field_kind)
                    .map(|f| f.text().to_owned());
                let _ = self.clipboard_mut();
                let clip = self.window_host.clipboard.as_mut();
                if let Some(field) = self.settings.text_field_mut(field_kind) {
                    handle_field_key(
                        field,
                        event,
                        self.pointer.input_state.modifiers,
                        cmd,
                        clip,
                    );
                }
                if before_text.as_deref()
                    != self.settings.text_field(field_kind).map(|f| f.text())
                {
                    self.on_settings_field_edited(field_kind);
                }
                self.reset_blink();
                self.request_redraw();
            }
            return;
        }
        if self.focus == Focus::AgentPanel {
            if chord.is_some_and(|c| self.prefs_state.shortcuts.matches(ShortcutAction::ToggleAgentPanel, c)) {
                self.toggle_agent_panel();
                return;
            }
            if cmd {
                if self.tabs_state.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else {
                    self.set_focus(Focus::Terminal);
                    self.restore_inline_agent_for_active_pane();
                }
            } else {
                self.on_key_agent_panel(event);
                return;
            }
        }
        if self.focus == Focus::Rename {
            self.on_key_rename(event, cmd);
            return;
        }
        if self.focus == Focus::InlineAgent {
            self.on_key_inline_agent(event, cmd);
            return;
        }
        if self.focus == Focus::Find {
            self.on_key_find(event, cmd);
            return;
        }
        if self.focus == Focus::CommandPalette {
            self.on_key_command_palette(event, cmd);
            return;
        }
        if self.tabs_state.header_state.hover_state.link_hints.is_some() && self.on_key_link_hints(event, cmd) {
            return;
        }

        // Toast 的错误恢复动作可直接 `⌘↩` 执行：复用鼠标点击的同一分发路径，
        // 同时不覆盖用户已经自定义给该组合键的终端动作。
        if self.focus == Focus::Terminal
            && self.tabs_state.header_state.toast.action.is_some()
            && cmd
            && event.logical_key == Key::Named(NamedKey::Enter)
            && self.ime.preedit.is_empty()
            && chord.is_none_or(|c| self.prefs_state.shortcuts.lookup(c, ShortcutScope::Terminal).is_none())
            && !self.terminal_application_priority_yields_key(m)
        {
            self.execute_header_hit(HeaderHit::ErrorAction);
            return;
        }

        // 终端已退出或崩溃时，仅无修饰键的 Enter 重新启动（避免 `⇧⌘↩` 放大/还原分屏误重启）。
        if event.logical_key == Key::Named(NamedKey::Enter)
            && !cmd
            && !m.shift_key()
            && !m.alt_key()
            && !m.control_key()
            && (self.window_host.flags.crashed
                || self
                    .tabs_state.tabs
                    .get(self.tabs_state.active)
                    .is_some_and(|t| t.ended.is_some()))
        {
            self.restart_active_tab();
            return;
        }

        // IME 组字期间仅放行带 `⌘`（非 macOS 带 `Ctrl`）的快捷键，避免吞掉输入法选词或拼写。
        let allow_shortcut = self.ime.preedit.is_empty()
            || m.super_key()
            || (!cfg!(target_os = "macos") && m.control_key());
        if allow_shortcut {
            if let Some(c) = chord
                && let Some(action) = self.prefs_state.shortcuts.lookup(c, ShortcutScope::Terminal)
                && !self.terminal_application_priority_yields_action(action, m)
                && self.execute_shortcut_action(action)
            {
                return;
            }
            // macOS 上保留 `Shift+Home/End` 滚回顶部/底部兼容（前提是未被自定义为其他动作且不在替代屏幕）。
            if !cmd
                && !m.alt_key()
                && !m.control_key()
                && m.shift_key()
                && !self.terminal_application_priority_yields_key(m)
                && matches!(
                    &event.logical_key,
                    Key::Named(NamedKey::Home | NamedKey::End)
                )
                && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active)
            {
                let (_, limit) = tab.scroll_position();
                if limit > 0.0 && !tab.modes.has(Modes::ALT_SCREEN) {
                    let target = if matches!(&event.logical_key, Key::Named(NamedKey::Home)) {
                        limit
                    } else {
                        0.0
                    };
                    tab.set_scroll_position(target);
                    self.fetch_missing_history();
                    self.request_scroll_redraw(perf::RedrawCause::Input);
                    return;
                }
            }
            // `⌘1..9` 快速切换标签（自定义绑定优先；未命中自定义表时保留原生数字键切标签）。
            if cmd
                && !m.alt_key()
                && let Some(ch @ '1'..='9') = key_base_char(event, m)
            {
                let digit = (ch as u8 - b'0') as usize;
                if !self.tabs_state.tabs.is_empty() {
                    let idx = if digit == 9 && self.tabs_state.tabs.len() >= 9 {
                        self.tabs_state.tabs.len() - 1
                    } else {
                        digit - 1
                    };
                    self.activate_tab(idx);
                }
                return;
            }
        }

        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        // 在终端空闲且无冲突（无修饰、非 IME 组字、非 alt-screen、无运行中任务、非 Agent）时，
        // 允许按 `Esc` 直接关闭已打开的查找条（不区分本地 / 远程 / 容器 / Root）。
        let no_mods = !m.control_key() && !m.alt_key() && !m.super_key() && !m.shift_key();
        if no_mods
            && event.logical_key == Key::Named(NamedKey::Escape)
            && self.focus == Focus::Terminal
            && self.tabs_state.search_state.find.is_some()
            && self.ime.preedit.is_empty()
            && !tab.modes.has(Modes::ALT_SCREEN)
            && ipc_ops::pane_effective_busy(tab).is_none()
            && !self
                .pane_agent_snapshot(tab.id)
                .is_some_and(|s| s.agent_name.is_some())
        {
            self.close_find();
            return;
        }
        // 终端行首 `?` / `？` 触发行内无交互 Agent 快捷指令（不向 PTY 发送 `?`）。
        if !self.terminal_application_priority_active()
            && !m.control_key()
            && !m.alt_key()
            && !m.super_key()
            && super::inline_agent::is_question_key_event(event)
            && self.can_trigger_inline_agent()
        {
            self.open_inline_agent_from_key();
            return;
        }
        // Shell Vi 模式空提示符 `Esc` 状态分类（仅终端焦点、无弹窗且非 IME 组字态时跟踪，不阻断按键透传 PTY）。
        let vi_action = if self.focus == Focus::Terminal
            && !self.settings.open
            && self.window_host.confirm.is_none()
            && self.ime.preedit.is_empty()
        {
            super::inline_agent::classify_vi_esc_key(
                &event.logical_key,
                key_base_char(event, m),
                m.control_key(),
                m.alt_key(),
                m.super_key(),
                m.shift_key(),
            )
        } else {
            super::inline_agent::ViEscAction::Keep
        };
        let option_meta = self.option_is_meta();
        let shift_enter_newline = self.prefs_state.prefs.shift_enter_newline;
        if self.active_tab_broadcast().is_some() {
            // 广播输入：按各目标窗格自身的 modes（DECCKM 等）与 keyboard 协议独立编码按键。
            let targets: Vec<(u16, Modes, u8)> = tab
                .split_order()
                .into_iter()
                .map(|p| (p.id, p.modes, p.keyboard))
                .collect();
            let mut sent = false;
            for (pane_id, modes, keyboard) in targets {
                if let Some(bytes) = encode_key(event, m, option_meta, shift_enter_newline, modes, keyboard) {
                    self.tabs_state.agent_panel.inline_agent.apply_vi_esc_action(
                        pane_id,
                        modes.has(Modes::ALT_SCREEN),
                        vi_action,
                    );
                    if !sent {
                        self.reset_blink();
                        self.pointer.rect_select = None;
                        if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                            tab.selection = None;
                        }
                        sent = true;
                    }
                    self.send_bytes_to_pane(pane_id, bytes);
                }
            }
            if sent {
                self.request_redraw_with(perf::RedrawCause::Input);
            }
        } else {
            let (pane_id, modes, keyboard) = (tab.id, tab.modes, tab.keyboard);
            if let Some(bytes) = encode_key(event, m, option_meta, shift_enter_newline, modes, keyboard) {
                self.tabs_state.agent_panel.inline_agent.apply_vi_esc_action(
                    pane_id,
                    modes.has(Modes::ALT_SCREEN),
                    vi_action,
                );
                self.pointer.rect_select = None;
                if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                    tab.selection = None;
                }
                self.send_input(bytes);
            }
        }
    }
}
