//! 链接提示模式（Link Hint Mode）键盘输入处理。

use crate::app::*;
use crate::app::shortcuts::key_base_char;

impl TincApp {
    pub(super) fn on_key_link_hints(&mut self, event: &KeyEvent, cmd: bool) -> bool {
        let Some(active_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            self.tabs_state.header_state.hover_state.link_hints = None;
            return false;
        };
        if self
            .tabs_state
            .header_state
            .hover_state
            .link_hints
            .as_ref()
            .is_some_and(|s| s.pane_id != active_id)
        {
            self.tabs_state.header_state.hover_state.link_hints = None;
            return false;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.tabs_state.header_state.hover_state.link_hints = None;
                self.request_redraw();
                return true;
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(state) = &mut self.tabs_state.header_state.hover_state.link_hints {
                    state.input.pop();
                    self.request_redraw();
                }
                return true;
            }
            _ => {}
        }
        if !cmd
            && !self.pointer.input_state.modifiers.control_key()
            && !self.pointer.input_state.modifiers.alt_key()
            && let Some(ch) = key_base_char(event, self.pointer.input_state.modifiers)
            && ch.is_ascii_alphabetic()
        {
            let lower = ch.to_ascii_lowercase();
            enum HintOutcome {
                Match(LinkTarget, String),
                Prefix,
                Miss,
            }
            let outcome = if let Some(state) =
                &mut self.tabs_state.header_state.hover_state.link_hints
            {
                state.input.push(lower);
                if let Some(hit) = state.hints.iter().find(|h| h.label == state.input) {
                    HintOutcome::Match(hit.target.clone(), hit.raw.clone())
                } else if state.hints.iter().any(|h| h.label.starts_with(&state.input)) {
                    HintOutcome::Prefix
                } else {
                    HintOutcome::Miss
                }
            } else {
                HintOutcome::Miss
            };
            match outcome {
                HintOutcome::Match(target, raw) => {
                    self.tabs_state.header_state.hover_state.link_hints = None;
                    if self.pointer.input_state.modifiers.shift_key() {
                        if let Some(cb) = self.clipboard_mut() {
                            let _ = cb.set_text(raw);
                        }
                        self.show_notice_level(
                            NoticeLevel::Info,
                            crate::i18n::tr("已复制链接到剪贴板", "Copied link to clipboard")
                                .to_owned(),
                        );
                    } else {
                        self.open_link_target(target);
                    }
                    self.request_redraw();
                }
                HintOutcome::Prefix => {
                    self.request_redraw();
                }
                HintOutcome::Miss => {
                    self.tabs_state.header_state.hover_state.link_hints = None;
                    self.request_redraw();
                }
            }
            return true;
        }
        self.tabs_state.header_state.hover_state.link_hints = None;
        self.request_redraw();
        true
    }
}
