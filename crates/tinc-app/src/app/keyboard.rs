//! 键盘事件、文件拖入、修饰键状态与输入框按键分发（按职责拆分到 `keyboard/*`）。

use super::*;
use super::shortcuts::key_base_char;

mod encode;
mod ime;
mod inline_agent;
mod link_hints;
mod on_key;
mod settings_nav;
mod shortcuts;
mod tab_hints;

impl TincApp {
    /// 处理从 Finder 拖入的文件或目录路径：本地粘贴转义路径，SSH 终端自动上传远端并粘贴远端路径。
    pub fn on_dropped_file(&mut self, path: &Path) {
        if self.window_host.flags.is_settings_window {
            return;
        }
        self.handle_dropped_file(path);
    }

    /// 处理修饰键状态变化：更新 `hover_link` 与 `option_side`；录制快捷键时刷新实时修饰键预览。
    pub fn on_modifiers_changed(&mut self, state: ModifiersState) {
        self.pointer.input_state.modifiers = state;
        if !state.alt_key() {
            self.pointer.input_state.option_side = (false, false);
        }
        self.update_tab_number_hints();
        if self.focus == Focus::ShortcutRecord {
            self.request_redraw();
            return;
        }
        if !self.settings.open
            && self.window_host.confirm.is_none()
            && matches!(self.pointer.drag, Drag::None)
            && !self.in_agent_sidebar(
                self.pointer.input_state.mouse.0,
                self.pointer.input_state.mouse.1,
            )
        {
            let link = if self.tabs_state.header_state.hover_state.hover.is_none()
                && self.tabs_state.header_state.hover_state.hover_split.is_none()
                && !self.tabs_state.header_state.hover_state.hover_sticky
                && self.tabs_state.header_state.hover_state.hover_band.is_none()
            {
                self.link_at(
                    self.pointer.input_state.mouse.0,
                    self.pointer.input_state.mouse.1,
                )
            } else {
                None
            };
            if link != self.tabs_state.header_state.hover_state.hover_link {
                self.tabs_state.header_state.hover_state.hover_link = link;
                self.update_cursor_icon();
                self.request_redraw();
            }
        }
    }

    /// 在按键事件到达时独立记录左/右 Option 键的按下与松开状态（对齐 Winc）。
    pub fn track_option_side(&mut self, event: &KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        match event.physical_key {
            PhysicalKey::Code(KeyCode::AltLeft) => self.pointer.input_state.option_side.0 = pressed,
            PhysicalKey::Code(KeyCode::AltRight) => {
                self.pointer.input_state.option_side.1 = pressed
            }
            _ => {}
        }
    }

    /// 判断当前按下的 Option 键是否应作为 Meta（ESC 前缀）发送（默认与 Winc 一致为左键）。
    pub(super) fn option_is_meta(&self) -> bool {
        if !cfg!(target_os = "macos") {
            return true;
        }
        match self.config.option_as_meta.unwrap_or(OptionAsMeta::Left) {
            OptionAsMeta::Left => self.pointer.input_state.option_side.0,
            OptionAsMeta::Right => self.pointer.input_state.option_side.1,
            OptionAsMeta::Both => true,
            OptionAsMeta::None => false,
        }
    }

    pub(super) fn on_key_rename(&mut self, event: &KeyEvent, cmd: bool) {
        if !self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::Enter | NamedKey::Escape)
            )
        {
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Enter) => self.finish_rename(true),
            Key::Named(NamedKey::Escape) => self.finish_rename(false),
            _ => {
                let _ = self.clipboard_mut();
                if let Some((_, field)) = self.tabs_state.search_state.rename.as_deref_mut() {
                    let clip = self.window_host.clipboard.as_mut();
                    handle_field_key(field, event, self.pointer.input_state.modifiers, cmd, clip);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
        }
    }

    pub(super) fn on_key_find(&mut self, event: &KeyEvent, cmd: bool) {
        if !self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(
                    NamedKey::Escape
                        | NamedKey::Enter
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                )
            )
        {
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.close_find(),
            Key::Named(NamedKey::Enter) => {
                self.step_find(!self.pointer.input_state.modifiers.shift_key());
            }
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown) => {
                let back = event.logical_key == Key::Named(NamedKey::ArrowUp);
                let changed = self
                    .tabs_state
                    .search_state
                    .find
                    .as_mut()
                    .is_some_and(|find| {
                        let ok = find.field.recall(back);
                        if ok {
                            find.near = None;
                        }
                        ok
                    });
                if changed {
                    self.recompute_find();
                }
                self.reset_blink();
                self.request_redraw();
            }
            _ => {
                let mut changed = false;
                let _ = self.clipboard_mut();
                if let Some(find) = &mut self.tabs_state.search_state.find {
                    let before = find.field.text().to_owned();
                    let clip = self.window_host.clipboard.as_mut();
                    handle_field_key(
                        &mut find.field,
                        event,
                        self.pointer.input_state.modifiers,
                        cmd,
                        clip,
                    );
                    changed = find.field.text() != before;
                    if changed {
                        find.near = None;
                    }
                }
                if changed {
                    self.recompute_find();
                }
                self.reset_blink();
                self.request_redraw();
            }
        }
    }
}

pub(super) fn handle_field_key(
    field: &mut TextField,
    event: &KeyEvent,
    m: ModifiersState,
    cmd: bool,
    clip: Option<&mut super::Clipboard>,
) {
    if cmd && let Some(c) = key_base_char(event, m) {
        match c {
            'a' => {
                field.select_all();
                return;
            }
            'c' => {
                if let Some(cb) = clip
                    && !field.selected_text().is_empty()
                {
                    let _ = cb.set_text(field.selected_text());
                }
                return;
            }
            'x' => {
                let selected = field.selected_text().to_owned();
                if !selected.is_empty() {
                    if let Some(cb) = clip {
                        let _ = cb.set_text(&selected);
                    }
                    field.insert("");
                }
                return;
            }
            'v' => {
                if let Some(text) = clip.and_then(|cb| cb.get_text().ok()) {
                    field.insert(&text);
                }
                return;
            }
            'z' if m.shift_key() => {
                field.redo();
                return;
            }
            'z' => {
                field.undo();
                return;
            }
            _ => {}
        }
    }
    let shift = m.shift_key();
    let unit = if m.alt_key() {
        FieldUnit::Word
    } else if cmd {
        FieldUnit::Line
    } else {
        FieldUnit::Char
    };
    match &event.logical_key {
        Key::Named(NamedKey::Backspace) => {
            field.delete(unit, false);
        }
        Key::Named(NamedKey::Delete) => {
            field.delete(unit, true);
        }
        Key::Named(NamedKey::ArrowLeft) => {
            field.move_caret(unit, false, shift);
        }
        Key::Named(NamedKey::ArrowRight) => {
            field.move_caret(unit, true, shift);
        }
        Key::Named(NamedKey::Home) => {
            field.move_to_edge(false, shift);
        }
        Key::Named(NamedKey::End) => {
            field.move_to_edge(true, shift);
        }
        _ => {
            if !cmd
                && !m.control_key()
                && let Some(text) = event.text.as_deref()
            {
                field.insert(text);
            }
        }
    }
}
