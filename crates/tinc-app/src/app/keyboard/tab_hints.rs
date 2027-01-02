//! 顶栏标签数字序号提示（`⌘1..9` / `Ctrl+Shift+1..9` 延迟显示与按键清除）。

use crate::app::*;

/// 按住切标签修饰键后等待多久再显示顶栏 `1..9` 序号（避免日常快捷键闪烁）。
const TAB_NUMBER_HINT_DELAY: Duration = Duration::from_millis(250);

fn tab_number_hint_digit(index: usize, len: usize) -> Option<char> {
    if len <= 1 {
        return None;
    }
    if index < 8 {
        Some((b'1' + index as u8) as char)
    } else if len >= 9 && index + 1 == len {
        Some('9')
    } else {
        None
    }
}

impl TincApp {
    /// 是否仅按住用于切换标签的修饰键（macOS 为 ⌘，其他平台为 Ctrl+Shift）。
    fn tab_switch_modifier_only(m: ModifiersState) -> bool {
        if cfg!(target_os = "macos") {
            m.super_key() && !m.control_key() && !m.alt_key() && !m.shift_key()
        } else {
            m.control_key() && m.shift_key() && !m.super_key() && !m.alt_key()
        }
    }

    /// 当前窗口与界面状态是否允许显示标签数字序号提示。
    fn can_show_tab_number_hints(&self) -> bool {
        self.window_host.flags.focused
            && !self.window_host.flags.is_settings_window
            && !self.settings.open
            && self.window_host.confirm.is_none()
            && self.window_host.popup_menu.is_none()
            && self.tabs_state.search_state.command_palette.is_none()
            && self.tabs_state.search_state.rename.is_none()
            && self.focus != Focus::ShortcutRecord
            && self.tabs_state.tabs.len() > 1
    }

    /// 第 `index` 个标签此刻应显示的快捷键数字（与 `⌘1..9` 原生切标签一致）。
    pub(crate) fn tab_number_hint(&self, index: usize) -> Option<char> {
        if !matches!(
            self.tabs_state.header_state.tab_number_hints,
            ui_state::TabNumberHints::Shown
        ) {
            return None;
        }
        tab_number_hint_digit(index, self.tabs_state.tabs.len())
    }

    /// 修饰键变化后更新标签数字序号提示状态。
    pub(crate) fn update_tab_number_hints(&mut self) {
        if self.can_show_tab_number_hints()
            && Self::tab_switch_modifier_only(self.pointer.input_state.modifiers)
        {
            if matches!(
                self.tabs_state.header_state.tab_number_hints,
                ui_state::TabNumberHints::Hidden
            ) {
                self.tabs_state.header_state.tab_number_hints =
                    ui_state::TabNumberHints::Armed(Instant::now() + TAB_NUMBER_HINT_DELAY);
            }
        } else {
            self.clear_tab_number_hints();
        }
    }

    /// 清除标签数字序号提示（含尚未到期的等待状态）。
    pub(crate) fn clear_tab_number_hints(&mut self) {
        let was_shown = matches!(
            self.tabs_state.header_state.tab_number_hints,
            ui_state::TabNumberHints::Shown
        );
        self.tabs_state.header_state.tab_number_hints = ui_state::TabNumberHints::Hidden;
        if was_shown {
            self.request_tab_number_hints_redraw();
        }
    }

    /// 推进标签数字序号提示的延迟显示；返回仍需等待的唤醒时刻。
    pub(crate) fn tab_number_hints_tick(&mut self, now: Instant) -> Option<Instant> {
        let ui_state::TabNumberHints::Armed(due) = self.tabs_state.header_state.tab_number_hints
        else {
            return None;
        };
        if !self.can_show_tab_number_hints()
            || !Self::tab_switch_modifier_only(self.pointer.input_state.modifiers)
        {
            self.tabs_state.header_state.tab_number_hints = ui_state::TabNumberHints::Hidden;
            return None;
        }
        if now < due {
            return Some(due);
        }
        self.tabs_state.header_state.tab_number_hints = ui_state::TabNumberHints::Shown;
        self.request_tab_number_hints_redraw();
        None
    }

    /// 按下非修饰键时清除提示：仅当按下的仍为 `1..9` 数字键时保留（允许连续切标签）。
    pub(crate) fn tab_number_hints_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        if matches!(
            event.logical_key,
            Key::Named(
                NamedKey::Shift
                    | NamedKey::Control
                    | NamedKey::Alt
                    | NamedKey::Super
                    | NamedKey::Meta
            )
        ) {
            return;
        }
        match self.tabs_state.header_state.tab_number_hints {
            ui_state::TabNumberHints::Hidden => {}
            ui_state::TabNumberHints::Armed(_) => {
                self.tabs_state.header_state.tab_number_hints = ui_state::TabNumberHints::Hidden;
            }
            ui_state::TabNumberHints::Shown => {
                let is_digit = matches!(
                    &event.logical_key,
                    Key::Character(s)
                        if s.chars().count() == 1
                            && matches!(s.chars().next(), Some('1'..='9'))
                );
                if !is_digit {
                    self.clear_tab_number_hints();
                }
            }
        }
    }

    fn request_tab_number_hints_redraw(&mut self) {
        let header = self.header_rect();
        if !self.partial_blocked_for_scope() && header.w > 0.0 && header.h > 0.0 {
            self.request_damage_rects(&[header]);
        } else {
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tab_number_hint_tests {
    use super::tab_number_hint_digit;

    #[test]
    fn maps_tabs_to_native_switch_digits() {
        assert_eq!(tab_number_hint_digit(0, 1), None);
        assert_eq!(tab_number_hint_digit(0, 3), Some('1'));
        assert_eq!(tab_number_hint_digit(2, 3), Some('3'));
        assert_eq!(tab_number_hint_digit(7, 9), Some('8'));
        assert_eq!(tab_number_hint_digit(8, 9), Some('9'));
        assert_eq!(tab_number_hint_digit(8, 12), None);
        assert_eq!(tab_number_hint_digit(11, 12), Some('9'));
    }
}
