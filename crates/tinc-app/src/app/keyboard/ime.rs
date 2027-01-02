//! IME 输入法事件分发、组字锚点保持、提交与设置字段编辑联动。

use crate::app::*;

impl TincApp {
    /// 统一分发 winit 与 X11 XIM 的 IME 事件（组字与提交），忽略其余状态事件。
    pub fn on_ime(&mut self, ime: winit::event::Ime) {
        match ime {
            winit::event::Ime::Preedit(text, cursor) => self.on_ime_preedit(&text, cursor),
            winit::event::Ime::Commit(text) => self.on_ime_commit(&text),
            _ => {}
        }
    }

    /// 组字期间更新终端候选框锚点格：光标在新位置停留满 `100ms` 才跟随，避开全屏程序重绘抖动。
    pub(crate) fn hold_terminal_preedit(&mut self, now: Instant) -> Option<Instant> {
        const IME_CELL_SETTLE: Duration = Duration::from_millis(100);

        let cursor = (!self.preedit_at(Focus::Terminal).is_empty())
            .then(|| self.tabs_state.tabs.get(self.tabs_state.active).map(|tab| tab.cursor))
            .flatten();
        let Some(cursor) = cursor else {
            self.ime.terminal_cell = None;
            return None;
        };
        let cell = (cursor.row, cursor.col);
        let held = self.ime.terminal_cell.get_or_insert(HeldCell {
            at: cell,
            pending: None,
        });
        if held.at == cell {
            held.pending = None;
            return None;
        }
        let due = match held.pending {
            Some((to, due)) if to == cell => due,
            _ => {
                let due = now + IME_CELL_SETTLE;
                held.pending = Some((cell, due));
                due
            }
        };
        if now < due {
            return Some(due);
        }
        held.at = cell;
        held.pending = None;
        self.request_redraw();
        None
    }

    /// 处理输入法组字更新（`Ime::Preedit`）。
    pub fn on_ime_preedit(&mut self, text: &str, cursor: Option<(usize, usize)>) {
        if self.window_host.confirm.is_some() {
            return;
        }
        self.ime.preedit_cursor = cursor;
        match self.focus {
            Focus::Terminal => {
                self.ime.preedit.clear();
                self.ime.preedit.push_str(text);
                if text.is_empty() {
                    self.ime.terminal_cell = None;
                } else {
                    let _ = self.hold_terminal_preedit(Instant::now());
                }
            }
            Focus::Find
            | Focus::CommandPalette
            | Focus::Rename
            | Focus::InlineAgent
            | Focus::SettingsField(_) => {
                self.ime.field_preedit.clear();
                self.ime.field_preedit.push_str(text);
            }
            Focus::AgentPanel | Focus::ShortcutRecord => {}
        }
        self.reset_blink();
        self.request_redraw();
    }

    /// 设置页任意单行输入框文本发生实质修改后的统一联动副作用（重置搜索滚动）。
    pub(in crate::app) fn on_settings_field_edited(&mut self, field: settings::SettingsTextField) {
        match field {
            settings::SettingsTextField::Search => self.settings.scroll = 0.0,
            settings::SettingsTextField::AgentExtraArgs
            | settings::SettingsTextField::TerminalFontFeatures
            | settings::SettingsTextField::CustomAgentRename
            | settings::SettingsTextField::StepperValue(_) => {}
        }
    }

    pub fn on_ime_commit(&mut self, text: &str) {
        if self.window_host.confirm.is_some() {
            return;
        }
        self.ime.preedit.clear();
        self.ime.field_preedit.clear();
        self.ime.preedit_cursor = None;
        self.ime.terminal_cell = None;
        match self.focus {
            Focus::SettingsField(field_kind) => {
                if let Some(field) = self.settings.text_field_mut(field_kind) {
                    field.insert(text);
                }
                if !text.is_empty() {
                    self.on_settings_field_edited(field_kind);
                }
                self.reset_blink();
                self.request_redraw();
            }
            Focus::Rename => {
                if let Some((_, field)) = self.tabs_state.search_state.rename.as_deref_mut() {
                    field.insert(text);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::Find => {
                if let Some(find) = &mut self.tabs_state.search_state.find {
                    find.field.insert(text);
                    self.recompute_find();
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::CommandPalette => {
                if let Some(pal) = &mut self.tabs_state.search_state.command_palette {
                    pal.field.insert(text);
                    self.recompute_command_palette();
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::AgentPanel | Focus::ShortcutRecord => {}
            Focus::InlineAgent => {
                if self
                    .tabs_state
                    .agent_panel
                    .inline_agent
                    .consume_duplicate_question_ime(text)
                {
                    return;
                }
                let empty = self
                    .tabs_state
                    .agent_panel
                    .inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.field.text().is_empty());
                if !self.has_custom_inline_agent_shortcut()
                    && crate::app::inline_agent::should_escape_with_question(empty, true, text)
                {
                    self.escape_inline_agent_with_question();
                } else if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut()
                {
                    prompt.field.insert(text);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::Terminal => {
                if !self.settings.open {
                    if self
                        .tabs_state
                        .agent_panel
                        .inline_agent
                        .consume_duplicate_question_ime(text)
                    {
                        return;
                    }
                    if crate::app::inline_agent::is_inline_agent_trigger_text(text)
                        && self.can_trigger_inline_agent()
                    {
                        self.open_inline_agent();
                        return;
                    }
                    if self.window_host.confirm.is_none()
                        && crate::app::inline_agent::is_vi_insert_trigger_text(text)
                        && let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active)
                        && !tab.modes.has(Modes::ALT_SCREEN)
                    {
                        self.tabs_state.agent_panel.inline_agent.clear_vi_esc(tab.id);
                    }
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.selection = None;
                    }
                    self.send_input(text.as_bytes().to_vec());
                }
            }
        }
    }
}
