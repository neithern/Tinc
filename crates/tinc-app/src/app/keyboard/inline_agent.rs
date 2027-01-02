//! 终端行内 `?` / `？` Agent 快捷指令输入框键盘处理。

use crate::app::*;
use crate::app::shortcuts::{KeyChord, ShortcutAction, key_base_char};

use super::handle_field_key;

impl TincApp {
    /// 处理终端行内 `?` / `？` Agent 快捷指令输入框的键盘输入。
    pub(super) fn on_key_inline_agent(&mut self, event: &KeyEvent, cmd: bool) {
        let m = self.pointer.input_state.modifiers;
        if !self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(
                    NamedKey::Enter
                        | NamedKey::Escape
                        | NamedKey::Tab
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                )
            )
        {
            return;
        }
        // `Esc`（无修饰）、`Ctrl+C` 或再次按下自定义呼出快捷键，取消行内指令模式。
        let matches_custom_toggle = self.ime.field_preedit.is_empty()
            && KeyChord::from_winit(event, m)
                .is_some_and(|c| self.prefs_state.shortcuts.matches(ShortcutAction::OpenInlineAgent, c));
        if matches_custom_toggle
            || (event.logical_key == Key::Named(NamedKey::Escape)
                && !m.control_key()
                && !m.alt_key()
                && !m.super_key())
            || (m.control_key()
                && !m.alt_key()
                && !m.super_key()
                && !m.shift_key()
                && key_base_char(event, m) == Some('c'))
        {
            self.cancel_inline_agent();
            return;
        }
        let is_empty = self
            .tabs_state
            .agent_panel
            .inline_agent
            .active
            .as_ref()
            .is_some_and(|p| p.field.text().is_empty());
        // 空内容态按 `Backspace` 退出行内模式。
        if is_empty
            && self.ime.field_preedit.is_empty()
            && !cmd
            && !m.control_key()
            && !m.alt_key()
            && event.logical_key == Key::Named(NamedKey::Backspace)
        {
            self.cancel_inline_agent();
            return;
        }
        // 空内容态连按第 2 个 `?` / `？`（仅默认问号触发模式下）：逃逸并向 PTY 透传原样 `?`。
        if !self.has_custom_inline_agent_shortcut()
            && is_empty
            && self.ime.field_preedit.is_empty()
            && !m.control_key()
            && !m.alt_key()
            && !m.super_key()
            && crate::app::inline_agent::is_question_key_event(event)
        {
            self.escape_inline_agent_with_question();
            self.tabs_state
                .agent_panel
                .inline_agent
                .note_question_key_handled();
            return;
        }
        self.tabs_state
            .agent_panel
            .inline_agent
            .clear_question_key_guard();
        // `Tab` 循环切换目标 Agent。
        if event.logical_key == Key::Named(NamedKey::Tab)
            && !m.control_key()
            && !m.alt_key()
            && !m.super_key()
        {
            self.cycle_inline_agent_target();
            return;
        }
        // `Shift+Enter` 在单行输入区内插入空格分隔；无修饰 `Enter` 提交。
        if event.logical_key == Key::Named(NamedKey::Enter)
            && !m.control_key()
            && !m.alt_key()
            && !m.super_key()
        {
            if m.shift_key() {
                if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut() {
                    prompt.field.insert(" ");
                    self.reset_blink();
                    self.request_redraw();
                }
            } else {
                self.submit_inline_agent();
            }
            return;
        }
        // `↑` / `↓` 翻阅最近 20 条 `?` 指令历史。
        if matches!(
            event.logical_key,
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown)
        ) && !m.control_key()
            && !m.alt_key()
            && !m.super_key()
            && !m.shift_key()
        {
            let back = event.logical_key == Key::Named(NamedKey::ArrowUp);
            if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut()
                && !prompt.field.text().contains('\n')
                && prompt.field.recall(back)
            {
                self.reset_blink();
                self.request_redraw();
            }
            return;
        }
        let _ = self.clipboard_mut();
        let clip = self.window_host.clipboard.as_mut();
        if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut() {
            handle_field_key(&mut prompt.field, event, self.pointer.input_state.modifiers, cmd, clip);
            self.reset_blink();
            self.request_redraw();
        }
    }
}
