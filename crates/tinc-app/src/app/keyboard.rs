//! 键盘快捷键、IME 输入法、剪贴板、文件拖入与命令块操作。

use super::*;
use super::shortcuts::{
    BindingCheck, KeyChord, ShortcutAction, ShortcutPending, ShortcutRecorder, ShortcutScope,
    apply_shortcut_override, key_base_char, reset_all_shortcuts, validate_binding,
};

impl TincApp {
    /// 处理从 Finder 拖入的文件或目录路径：本地粘贴转义路径，SSH 终端自动上传远端并粘贴远端路径。
    pub fn on_dropped_file(&mut self, path: &Path) {
        if self.is_settings_window {
            return;
        }
        self.handle_dropped_file(path);
    }

    /// 处理修饰键状态变化：更新 `hover_link` 与 `option_side`；录制快捷键时刷新实时修饰键预览。
    pub fn on_modifiers_changed(&mut self, state: ModifiersState) {
        self.modifiers = state;
        if !state.alt_key() {
            self.option_side = (false, false);
        }
        if self.focus == Focus::ShortcutRecord {
            self.request_redraw();
            return;
        }
        if !self.settings.open
            && self.confirm.is_none()
            && matches!(self.drag, Drag::None)
            && !self.in_agent_sidebar(self.mouse.0, self.mouse.1)
        {
            let link = if self.hover.is_none()
                && self.hover_split.is_none()
                && !self.hover_sticky
                && self.hover_band.is_none()
            {
                self.link_at(self.mouse.0, self.mouse.1)
            } else {
                None
            };
            if link != self.hover_link {
                self.hover_link = link;
                self.update_cursor_icon();
                self.request_redraw();
            }
        }
    }

    /// 在按键事件到达时独立记录左/右 Option 键的按下与松开状态（对齐 Winc）。
    pub fn track_option_side(&mut self, event: &KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        match event.physical_key {
            PhysicalKey::Code(KeyCode::AltLeft) => self.option_side.0 = pressed,
            PhysicalKey::Code(KeyCode::AltRight) => self.option_side.1 = pressed,
            _ => {}
        }
    }

    /// 判断当前按下的 Option 键是否应作为 Meta（ESC 前缀）发送（默认与 Winc 一致为左键）。
    pub(super) fn option_is_meta(&self) -> bool {
        if !cfg!(target_os = "macos") {
            return true;
        }
        match self.config.option_as_meta.unwrap_or(OptionAsMeta::Left) {
            OptionAsMeta::Left => self.option_side.0,
            OptionAsMeta::Right => self.option_side.1,
            OptionAsMeta::Both => true,
            OptionAsMeta::None => false,
        }
    }

    /// 折叠或展开当前命令块（优先选区/跳转定位所在块，否则取最后一个带输出的块）。
    pub(super) fn fold_active_block(&mut self, folded: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let target_id = tab
            .jump
            .or_else(|| {
                tab.selection
                    .and_then(|s| tab.block_at(s.anchor.line))
                    .and_then(|i| tab.blocks.get(i).map(|b| b.id))
            })
            .or_else(|| {
                tab.blocks
                    .iter()
                    .rev()
                    .find(|b| b.output.is_some())
                    .map(|b| b.id)
            });
        if let Some(id) = target_id {
            tab.set_folded(id, folded);
            self.fetch_missing_history();
            self.request_redraw();
        }
    }

    /// 复制指定命令块的命令行文本。
    pub(super) fn copy_block_command(&mut self, block_id: u32) {
        let Some(text) = self.tabs.get(self.active).and_then(|tab| {
            let b = tab.blocks.iter().find(|b| b.id == block_id)?;
            let trimmed = b.text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
            tab.line(b.command).map(|l| l.trimmed().to_owned())
        }) else {
            return;
        };
        if let Some(cb) = self.clipboard_mut() {
            let _ = cb.set_text(text);
        }
    }

    /// 复制指定命令块的输出内容（如历史行未缓存则先向辅助进程请求）。
    pub(super) fn copy_block_output(&mut self, block_id: u32) {
        let Some((tab_id, missing)) = self.tabs.get(self.active).and_then(|tab| {
            let b = tab.blocks.iter().find(|b| b.id == block_id)?;
            let start = b.output?.max(tab.history.0);
            let end = tab.block_end(b);
            if end <= start {
                return None;
            }
            let mut miss = (start..end).filter(|&l| tab.line(l).is_none());
            let missing = miss.next().map(|first| {
                let last = miss.next_back().unwrap_or(first);
                (first, last + 1)
            });
            Some((tab.id, missing))
        }) else {
            return;
        };
        if let Some(miss) = missing {
            self.request_history(tab_id, miss, ReqKind::CopyBlockOutput(block_id));
            return;
        }
        self.finish_copy_block_output(tab_id, block_id);
    }

    pub(super) fn finish_copy_block_output(&mut self, tab_id: u16, block_id: u32) {
        let Some(text) = self.pane_by_id_mut(tab_id).and_then(|tab| {
            let b = tab.blocks.iter().find(|b| b.id == block_id)?;
            let start = b.output?.max(tab.history.0);
            let end = tab.block_end(b);
            if end <= start {
                return None;
            }
            let mut out = String::new();
            for l in start..end {
                let Some(line) = tab.line(l) else { continue };
                if line.wrapped && l + 1 < end {
                    out.push_str(logical_text(line));
                } else {
                    out.push_str(line.trimmed());
                    if l + 1 < end {
                        out.push('\n');
                    }
                }
            }
            Some(out)
        }) else {
            return;
        };
        if let Some(cb) = self.clipboard_mut() {
            let _ = cb.set_text(text);
        }
    }

    /// 重新运行指定命令块中的命令。
    pub(super) fn rerun_block_command(&mut self, block_id: u32) {
        let Some(cmd) = self.tabs.get(self.active).and_then(|tab| {
            let b = tab.blocks.iter().find(|b| b.id == block_id)?;
            let trimmed = b.text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }) else {
            return;
        };
        let mut bytes = cmd.into_bytes();
        bytes.push(b'\r');
        self.send_input(bytes);
    }

    pub(super) fn report_mouse(&mut self, button: TermButton, action: MouseAction, cell: (u16, u16)) -> bool {
        let Some(pane_id) = self.tabs.get(self.active).map(|t| t.id) else {
            return false;
        };
        self.report_mouse_to(pane_id, button, action, cell)
    }

    pub(super) fn report_mouse_to(
        &mut self,
        pane_id: u16,
        button: TermButton,
        action: MouseAction,
        cell: (u16, u16),
    ) -> bool {
        let Some(modes) = self.pane_by_id(pane_id).map(|t| t.modes) else {
            return false;
        };
        let mods = Mods {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            ctrl: self.modifiers.control_key(),
        };
        let mut bytes = Vec::new();
        if input::mouse(button, action, cell, mods, modes, &mut bytes) {
            self.send_bytes_to_pane(pane_id, bytes);
            self.request_redraw_with(perf::RedrawCause::Input);
            true
        } else {
            false
        }
    }

    /// 将当前普通 Shell 命令行（含软折行多行命令）内的光标移动到点击位置 `point`。
    ///
    /// 在替代屏幕、进程已退出、程序已开启鼠标上报，或 OSC 133 显示命令正在运行/点击在命令行之前时跳过。
    pub(super) fn move_shell_cursor_to(&mut self, point: Point) -> bool {
        let bytes = self.tabs.get(self.active).and_then(|tab| {
            if tab.modes.has(Modes::ALT_SCREEN)
                || tab.ended.is_some()
                || input::wants_mouse(tab.modes)
            {
                return None;
            }
            let min_line = if let Some(last) = tab.blocks.last() {
                if last.running() || point.line < last.command {
                    return None;
                }
                last.command
            } else {
                0
            };
            let cursor_line = tab.history.1 + u64::from(tab.cursor.row);
            let mut logical_start = cursor_line;
            while logical_start > min_line
                && tab.line(logical_start - 1).is_some_and(|l| l.wrapped)
            {
                logical_start -= 1;
            }
            let mut logical_end = cursor_line;
            while tab.line(logical_end).is_some_and(|l| l.wrapped)
                && tab.line(logical_end + 1).is_some()
            {
                logical_end += 1;
            }
            if point.line < logical_start || point.line > logical_end {
                return None;
            }
            let (key, steps) = if point.line == cursor_line {
                let line = tab.line(cursor_line)?;
                input::cursor_steps(&line.text, usize::from(tab.cursor.col), point.col)
            } else {
                let offset = |target_line: u64, target_col: usize| -> Option<usize> {
                    let mut chars = 0usize;
                    for lno in logical_start..target_line {
                        let line = tab.line(lno)?;
                        chars += input::cursor_steps(&line.text, 0, usize::MAX).1;
                    }
                    let line = tab.line(target_line)?;
                    chars += input::cursor_steps(&line.text, 0, target_col).1;
                    Some(chars)
                };
                let from = offset(cursor_line, usize::from(tab.cursor.col))?;
                let to = offset(point.line, point.col)?;
                if to > from {
                    (TermKey::Right, to - from)
                } else {
                    (TermKey::Left, from - to)
                }
            };
            if steps == 0 {
                return None;
            }
            let mut out = Vec::new();
            for _ in 0..steps {
                input::encode(key, Mods::default(), tab.modes, tab.keyboard, &mut out);
            }
            (!out.is_empty()).then_some(out)
        });
        let Some(bytes) = bytes else {
            return false;
        };
        self.send_input(bytes);
        true
    }

    /// 当前设置页键盘导航是否生效（文本输入框仍由字段处理，不抢方向键/Enter）。
    fn settings_keyboard_nav_active(&self) -> bool {
        self.settings.open
            && self.settings.keyboard_hit.is_some()
            && !matches!(
                self.focus,
                Focus::SettingsSearch
                    | Focus::SettingsHcPath
                    | Focus::SettingsAgentArgs
                    | Focus::ShortcutRecord
            )
    }

    /// 将文本字段焦点映射为对应的设置命中项，供 Tab 从输入框无缝进入键盘导航。
    fn settings_field_focus_hit(&self) -> Option<settings::Hit> {
        match self.focus {
            Focus::SettingsSearch => Some(settings::Hit::Search),
            Focus::SettingsHcPath => Some(settings::Hit::HcPathInput),
            Focus::SettingsAgentArgs => Some(settings::Hit::AgentExtraArgsInput),
            _ => None,
        }
    }

    /// 在可见且可操作的命中项之间循环键盘焦点。
    fn cycle_settings_keyboard_focus(&mut self, forward: bool, hint: Option<settings::Hit>) {
        let search_results_only = self.settings.searching();
        let choices: Vec<settings::Hit> = self
            .settings
            .hits
            .iter()
            .filter_map(|(_, hit)| {
                (settings::is_keyboard_navigable(*hit)
                    && (!search_results_only || settings::is_keyboard_result_hit(*hit)))
                    .then_some(*hit)
            })
            .collect();
        if choices.is_empty() {
            self.settings.keyboard_hit = None;
            return;
        }
        // 文本输入框仍是当前焦点时以其对应的命中项为准，忽略之前可能残留的键盘焦点。
        let current = hint
            .or(self.settings.keyboard_hit)
            .and_then(|hit| choices.iter().position(|choice| *choice == hit));
        if let Some(next) = settings::step_keyboard_index(current, choices.len(), forward) {
            self.settings.keyboard_hit = Some(choices[next]);
        }
    }

    /// 用当前命中项的矩形中心复用鼠标点击管线，确保键盘与鼠标走同一套设置操作。
    fn activate_settings_keyboard_focus(&mut self, hit: settings::Hit) -> bool {
        let Some(&(rect, _)) = self
            .settings
            .hits
            .iter()
            .find(|(_, candidate)| *candidate == hit)
        else {
            return false;
        };
        let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        self.on_mouse_settings(ElementState::Pressed, MouseButton::Left, x, y);
        true
    }

    /// 处理键盘事件。
    pub fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let m = self.modifiers;
        let cmd = if cfg!(target_os = "macos") {
            m.super_key()
        } else {
            m.control_key() && m.shift_key()
        };

        if let Some(confirm) = &mut self.confirm {
            match event.logical_key {
                Key::Named(NamedKey::Tab | NamedKey::ArrowLeft | NamedKey::ArrowRight) => {
                    confirm.focused = match confirm.focused {
                        ConfirmHit::Confirm => ConfirmHit::Cancel,
                        ConfirmHit::Cancel => ConfirmHit::Confirm,
                    };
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
                Key::Named(NamedKey::Enter | NamedKey::Space) => match confirm.focused {
                    ConfirmHit::Confirm => self.accept_confirm(),
                    ConfirmHit::Cancel => self.dismiss_confirm(),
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
        if chord.is_some_and(|c| self.shortcuts.matches(ShortcutAction::OpenSettings, c)) {
            if self.is_settings_window || self.settings.open {
                self.close_settings();
            } else {
                self.shell.open_settings(None);
            }
            self.request_redraw();
            return;
        }
        if self.settings.open {
            if let Some(c) = chord {
                if self.is_settings_window
                    && (self.shortcuts.matches(ShortcutAction::ClosePane, c)
                        || self.shortcuts.matches(ShortcutAction::CloseWindow, c))
                {
                    self.close_settings();
                    return;
                }
                if self.shortcuts.matches(ShortcutAction::Find, c) {
                    self.commit_active_settings_field();
                    self.set_focus(Focus::SettingsSearch);
                    self.request_redraw();
                    return;
                }
                if let Some(action) = self.shortcuts.lookup(c, ShortcutScope::Window)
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
            if self.settings.recorder.is_none() {
                let is_tab = event.logical_key == Key::Named(NamedKey::Tab) && !cmd;
                let is_page_down = event.logical_key == Key::Named(NamedKey::PageDown);
                let is_page_up = event.logical_key == Key::Named(NamedKey::PageUp);
                let in_settings_field = matches!(
                    self.focus,
                    Focus::SettingsSearch | Focus::SettingsHcPath | Focus::SettingsAgentArgs
                );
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
                let search_select = self.focus == Focus::SettingsSearch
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
                    let step = 240.0;
                    let delta = if is_page_down { step } else { -step };
                    self.settings.scroll = (self.settings.scroll + delta)
                        .clamp(0.0, self.settings.max_scroll);
                    self.settings.keyboard_hit = None;
                    self.request_redraw();
                    return;
                }
            }
            if event.logical_key == Key::Named(NamedKey::Escape) {
                if matches!(
                    self.focus,
                    Focus::SettingsSearch | Focus::SettingsHcPath | Focus::SettingsAgentArgs
                ) && !self.ime.field_preedit.is_empty()
                {
                    return;
                }
                if self.focus == Focus::SettingsHcPath {
                    self.cancel_hc_path_edit();
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                    return;
                }
                if self.focus == Focus::SettingsAgentArgs {
                    self.cancel_agent_extra_args_edit();
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                    return;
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
            if self.focus == Focus::SettingsAgentArgs {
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
                    self.commit_agent_extra_args();
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                    return;
                }
                let before_text = self
                    .settings
                    .command_preview_copied
                    .then(|| self.settings.agent_extra_args.text().to_owned());
                let _ = self.clipboard_mut();
                let clip = self.clipboard.as_mut();
                handle_field_key(
                    &mut self.settings.agent_extra_args,
                    event,
                    self.modifiers,
                    cmd,
                    clip,
                );
                if let Some(before) = before_text
                    && self.settings.agent_extra_args.text() != before
                {
                    self.settings.command_preview_copied = false;
                }
                self.reset_blink();
                self.request_redraw();
                return;
            }
            if self.focus == Focus::SettingsHcPath {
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
                    self.commit_hc_path();
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                    return;
                }
                let _ = self.clipboard_mut();
                let clip = self.clipboard.as_mut();
                handle_field_key(&mut self.settings.hc_path, event, self.modifiers, cmd, clip);
                self.reset_blink();
                self.request_redraw();
                return;
            }
            if self.focus == Focus::SettingsSearch {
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
                let _ = self.clipboard_mut();
                let clip = self.clipboard.as_mut();
                handle_field_key(&mut self.settings.search, event, self.modifiers, cmd, clip);
                self.settings.scroll = 0.0;
                self.reset_blink();
                self.request_redraw();
            }
            return;
        }
        if self.focus == Focus::AgentPanel {
            if chord.is_some_and(|c| self.shortcuts.matches(ShortcutAction::ToggleAgentPanel, c)) {
                self.toggle_agent_panel();
                return;
            }
            if cmd {
                if self.agent_panel.pending_payload.is_some() {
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
        if self.focus == Focus::GlobalFind {
            self.on_key_global_find(event, cmd);
            return;
        }
        if self.link_hints.is_some() && self.on_key_link_hints(event, cmd) {
            return;
        }

        // Toast 的错误恢复动作可直接 `⌘↩` 执行：复用鼠标点击的同一分发路径，
        // 同时不覆盖用户已经自定义给该组合键的终端动作。
        if self.focus == Focus::Terminal
            && self.error_action.is_some()
            && cmd
            && event.logical_key == Key::Named(NamedKey::Enter)
            && self.preedit.is_empty()
            && chord.is_none_or(|c| self.shortcuts.lookup(c, ShortcutScope::Terminal).is_none())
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
            && (self.crashed
                || self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| t.ended.is_some()))
        {
            self.restart_active_tab();
            return;
        }

        // IME 组字期间仅放行带 `⌘`（非 macOS 带 `Ctrl`）的快捷键，避免吞掉输入法选词或拼写。
        let allow_shortcut = self.preedit.is_empty()
            || m.super_key()
            || (!cfg!(target_os = "macos") && m.control_key());
        if allow_shortcut {
            if let Some(c) = chord
                && let Some(action) = self.shortcuts.lookup(c, ShortcutScope::Terminal)
                && self.execute_shortcut_action(action)
            {
                return;
            }
            // macOS 上保留 `Shift+Home/End` 滚回顶部/底部兼容（前提是未被自定义为其他动作且不在替代屏幕）。
            if !cmd
                && !m.alt_key()
                && !m.control_key()
                && m.shift_key()
                && matches!(
                    &event.logical_key,
                    Key::Named(NamedKey::Home | NamedKey::End)
                )
                && let Some(tab) = self.tabs.get_mut(self.active)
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
                    self.request_redraw();
                    return;
                }
            }
            // `⌘1..9` 快速切换标签（自定义绑定优先；未命中自定义表时保留原生数字键切标签）。
            if cmd
                && !m.alt_key()
                && let Some(ch @ '1'..='9') = key_base_char(event, m)
            {
                let digit = (ch as u8 - b'0') as usize;
                if !self.tabs.is_empty() {
                    let idx = if digit == 9 && self.tabs.len() >= 9 {
                        self.tabs.len() - 1
                    } else {
                        digit - 1
                    };
                    self.activate_tab(idx);
                }
                return;
            }
        }

        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        // 终端行首 `?` / `？` 触发行内无交互 Agent 快捷指令（不向 PTY 发送 `?`）。
        if !m.control_key()
            && !m.alt_key()
            && !m.super_key()
            && super::inline_agent::is_question_key_event(event)
            && self.can_trigger_inline_agent()
        {
            self.open_inline_agent();
            return;
        }
        // Shell Vi 模式空提示符 `Esc` 状态分类（仅终端焦点、无弹窗且非 IME 组字态时跟踪，不阻断按键透传 PTY）。
        let vi_action = if self.focus == Focus::Terminal
            && !self.settings.open
            && self.confirm.is_none()
            && self.preedit.is_empty()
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
        // 拦截 `Ctrl+\`：避免 `hc attach` 将其解释为 detach，改用 `hc keys` 透传给目标终端。
        if m.control_key()
            && !m.super_key()
            && !m.alt_key()
            && !m.shift_key()
            && key_base_char(event, m) == Some('\\')
            && let Some(hp) = self.hc_panes.get(&tab.id)
            && !hp.addr.is_empty()
        {
            hc::spawn_send_ctrl_backslash(self.hc_config.clone(), hp.addr.clone());
            return;
        }
        let option_meta = self.option_is_meta();
        let shift_enter_newline = self.prefs.shift_enter_newline;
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
                    self.inline_agent.apply_vi_esc_action(
                        pane_id,
                        modes.has(Modes::ALT_SCREEN),
                        vi_action,
                    );
                    if !sent {
                        self.reset_blink();
                        self.rect_select = None;
                        if let Some(tab) = self.tabs.get_mut(self.active) {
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
                self.inline_agent.apply_vi_esc_action(
                    pane_id,
                    modes.has(Modes::ALT_SCREEN),
                    vi_action,
                );
                self.rect_select = None;
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.selection = None;
                }
                self.send_input(bytes);
            }
        }
    }

    /// 执行由 `ShortcutMap` 命中的快捷键动作；返回 `false` 表示当前终端状态不消费该键（透传 PTY）。
    pub(super) fn execute_shortcut_action(&mut self, action: ShortcutAction) -> bool {
        match action {
            ShortcutAction::OpenSettings => {
                if self.is_settings_window || self.settings.open {
                    self.close_settings();
                } else {
                    self.shell.open_settings(None);
                }
                self.request_redraw();
            }
            ShortcutAction::NewWindow => self.shell.open_window(),
            ShortcutAction::CloseWindow => self.request_close_window(),
            ShortcutAction::NewTab => self.new_tab(self.active_cwd()),
            ShortcutAction::ReopenClosedTab => self.reopen_closed_tab(),
            ShortcutAction::ClosePane => self.close_active_pane(),
            ShortcutAction::SplitRight => self.split_active_tab(),
            ShortcutAction::SplitDown => self.split_active_tab_down(),
            ShortcutAction::ToggleZoomPane => self.toggle_zoom_pane(),
            ShortcutAction::EqualizeSplits => self.equalize_splits(),
            ShortcutAction::SwapPaneNext => self.swap_pane_next(),
            ShortcutAction::DetachPane => {
                if let Some(tab) = self.tabs.get(self.active) {
                    let pane_id = tab.id;
                    self.detach_pane_to_tab(self.active, pane_id);
                }
            }
            ShortcutAction::PrevTab => self.cycle_tab(false),
            ShortcutAction::NextTab => self.cycle_tab(true),
            ShortcutAction::PrevPane => self.cycle_pane(false),
            ShortcutAction::NextPane => self.cycle_pane(true),
            ShortcutAction::FocusPaneLeft => self.focus_pane_dir(PaneDir::Left),
            ShortcutAction::FocusPaneRight => self.focus_pane_dir(PaneDir::Right),
            ShortcutAction::FocusPaneUp => self.focus_pane_dir(PaneDir::Up),
            ShortcutAction::FocusPaneDown => self.focus_pane_dir(PaneDir::Down),
            ShortcutAction::ResizePaneLeft => {
                self.resize_active_pane(layout::SplitAxis::Horizontal, -0.05);
            }
            ShortcutAction::ResizePaneRight => {
                self.resize_active_pane(layout::SplitAxis::Horizontal, 0.05);
            }
            ShortcutAction::ResizePaneUp => {
                self.resize_active_pane(layout::SplitAxis::Vertical, -0.05);
            }
            ShortcutAction::ResizePaneDown => {
                self.resize_active_pane(layout::SplitAxis::Vertical, 0.05);
            }
            ShortcutAction::ToggleBroadcastInput => self.toggle_broadcast_input(),
            ShortcutAction::ToggleLockPane => self.toggle_lock_active_pane(),
            ShortcutAction::ToggleAgentPanel => {
                self.toggle_agent_panel();
                // 快捷键展开时交给边栏键盘焦点（↑↓/Enter 直接可用），鼠标点开则不抢终端输入焦点。
                if self.agent_panel.open && self.agent_panel.pending_payload.is_none() {
                    self.set_focus(Focus::AgentPanel);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            ShortcutAction::SendToAgent => self.send_to_agent_auto(),
            ShortcutAction::NextAttention => {
                let _ = self.jump_next_attention();
            }
            ShortcutAction::OpenInlineAgent => {
                if !self.can_open_inline_agent_via_shortcut() {
                    return false;
                }
                self.open_inline_agent();
            }
            ShortcutAction::LinkHintMode => self.enter_link_hint_mode(),
            ShortcutAction::Copy => self.copy_selection(false),
            ShortcutAction::Paste => self.paste_clipboard(),
            ShortcutAction::SelectAll => {
                self.rect_select = None;
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.select_all();
                    self.request_redraw();
                }
            }
            ShortcutAction::Clear => {
                if let Some(tab_id) = self.tabs.get(self.active).map(|t| t.id) {
                    self.send_to_pane_transport(tab_id, &ToHelper::Clear { tab: tab_id });
                }
            }
            ShortcutAction::Find => self.open_find(),
            ShortcutAction::GlobalFind => self.open_global_find(),
            ShortcutAction::UseSelectionForFind => self.open_find_with_selection(),
            ShortcutAction::PrevBlock => self.jump_block(true),
            ShortcutAction::NextBlock => self.jump_block(false),
            ShortcutAction::FoldOutput => self.fold_active_block(true),
            ShortcutAction::UnfoldOutput => self.fold_active_block(false),
            ShortcutAction::ScrollPageUp | ShortcutAction::ScrollPageDown => {
                let Some(tab) = self.tabs.get_mut(self.active) else {
                    return false;
                };
                let (pos, _) = tab.scroll_position();
                let dir = if action == ShortcutAction::ScrollPageUp {
                    1.0
                } else {
                    -1.0
                };
                let step = f64::from(tab.grid_rows().saturating_sub(1).max(1) as u32);
                tab.set_scroll_position(pos + dir * step);
                self.fetch_missing_history();
                self.request_redraw();
            }
            ShortcutAction::ScrollHalfPageUp | ShortcutAction::ScrollHalfPageDown => {
                let Some(tab) = self.tabs.get_mut(self.active) else {
                    return false;
                };
                let (pos, limit) = tab.scroll_position();
                if tab.modes.has(Modes::ALT_SCREEN) || limit <= 0.0 {
                    return false;
                }
                let dir = if action == ShortcutAction::ScrollHalfPageUp {
                    1.0
                } else {
                    -1.0
                };
                let step = f64::from((tab.grid_rows() / 2).max(1) as u32);
                tab.set_scroll_position(pos + dir * step);
                self.fetch_missing_history();
                self.request_redraw();
            }
            ShortcutAction::ScrollToTop | ShortcutAction::ScrollToBottom => {
                let Some(tab) = self.tabs.get_mut(self.active) else {
                    return false;
                };
                let (_, limit) = tab.scroll_position();
                if limit <= 0.0 {
                    return false;
                }
                let target = if action == ShortcutAction::ScrollToTop {
                    limit
                } else {
                    0.0
                };
                tab.set_scroll_position(target);
                self.fetch_missing_history();
                self.request_redraw();
            }
            ShortcutAction::ZoomIn => self.step_zoom(Some(true)),
            ShortcutAction::ZoomOut => self.step_zoom(Some(false)),
            ShortcutAction::ZoomReset => self.step_zoom(None),
            ShortcutAction::ToggleQuickTerminal => return false,
        }
        true
    }

    /// 打开设置界面：主窗口委托外壳聚焦单例设置窗口，独立设置窗口则直接激活并按需探测「集成」页。
    pub(super) fn open_settings(&mut self) {
        if !self.is_settings_window {
            self.shell.open_settings(None);
            return;
        }
        self.dismiss_tooltip();
        self.stash_inline_agent_for_switch();
        self.settings.open();
        self.settings
            .hc_path
            .set_text(self.hc_config.hc_path.as_deref().unwrap_or(""));
        self.settings
            .agent_extra_args
            .set_text(&self.prefs.inline_agent_extra_args);
        match self.settings.page {
            settings::Page::Agent => self.ensure_installed_agents_probed(),
            settings::Page::Integration => self.spawn_settings_probe(true, false),
            _ => {}
        }
    }

    /// 切换独立设置窗口的目标页面并刷新视图（用于快捷键/关于入口聚焦单例设置窗口）。
    pub(crate) fn open_settings_page(&mut self, page: Option<settings::Page>) {
        self.commit_active_settings_field();
        self.cancel_shortcut_recording();
        let open_search = page.is_none();
        if let Some(page) = page {
            if page == settings::Page::About {
                self.settings.search.set_text("");
            }
            self.settings.page = page;
            self.settings.scroll = 0.0;
        }
        self.open_settings();
        if open_search {
            self.set_focus(Focus::SettingsSearch);
        }
        self.request_redraw();
    }

    /// 在后台线程异步刷新设置「集成」页所需的 `herdr-core`、系统集成与 AI Agent 状态。
    pub(super) fn spawn_settings_probe(&mut self, clear_notices: bool, force: bool) {
        self.settings.spawn_integration_probe(
            self.hc_config.clone(),
            Arc::clone(&self.wake),
            clear_notices,
            force,
        );
    }

    /// 进入快捷键录制态：关闭输入法并暂停 macOS 顶部菜单加速键与 Carbon 全局热键。
    pub(super) fn start_shortcut_recording(&mut self, action: ShortcutAction) {
        if self.settings.recorder.is_some() {
            self.cancel_shortcut_recording();
        }
        self.settings.recorder = Some(ShortcutRecorder {
            action,
            pending: None,
        });
        self.focus = Focus::ShortcutRecord;
        self.ime.field_preedit.clear();
        self.ime_allowed = Some(false);
        if let Some(window) = &self.window {
            window.set_ime_allowed(false);
        }
        #[cfg(target_os = "macos")]
        {
            crate::macos::suspend_menu_shortcuts(true);
            let _ = crate::macos::suspend_quick_hotkey(true);
        }
        self.request_redraw();
    }

    /// 无条件幂等退出快捷键录制态，恢复焦点、IME 状态、macOS 菜单加速键与 Carbon 全局热键。
    pub(crate) fn cancel_shortcut_recording(&mut self) {
        let had_recorder = self.settings.recorder.take().is_some();
        let was_focus = self.focus == Focus::ShortcutRecord;
        if !had_recorder && !was_focus {
            return;
        }
        if was_focus {
            self.focus = Focus::Terminal;
        }
        self.ime_allowed = None;
        #[cfg(target_os = "macos")]
        {
            crate::macos::suspend_menu_shortcuts(false);
            if let Err(status) = crate::macos::suspend_quick_hotkey(false) {
                self.show_notice_level(
                    NoticeLevel::Warning,
                    crate::i18n::tr_fmt!(
                        "全局快捷键注册失败（错误码 {status}），可能已被系统或其他应用占用",
                        "Failed to register global shortcut (code {status}); it may already be in use by the system or another app"
                    ),
                );
            }
        }
        self.request_redraw();
    }

    fn on_key_shortcut_record(&mut self, event: &KeyEvent) {
        if event.repeat {
            return;
        }
        let Some(mut recorder) = self.settings.recorder else {
            self.cancel_shortcut_recording();
            return;
        };
        let m = self.modifiers;
        let no_mods = !m.control_key() && !m.alt_key() && !m.shift_key() && !m.super_key();
        if no_mods && event.logical_key == Key::Named(NamedKey::Escape) {
            self.cancel_shortcut_recording();
            return;
        }
        if no_mods
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::Backspace | NamedKey::Delete)
            )
        {
            self.commit_shortcut_binding(recorder.action, None, None);
            return;
        }
        let Some(chord) = KeyChord::from_winit(event, m) else {
            // 纯修饰键按下仅刷新实时预览
            self.request_redraw();
            return;
        };
        // 冲突或高危预警态下再次按下同一组合键即确认提交
        match recorder.pending {
            Some(ShortcutPending::Conflict { chord: prev, other }) if prev == chord => {
                self.commit_shortcut_binding(recorder.action, Some(chord), Some(other));
                return;
            }
            Some(ShortcutPending::Warning { chord: prev, .. }) if prev == chord => {
                self.commit_shortcut_binding(recorder.action, Some(chord), None);
                return;
            }
            _ => {}
        }
        let opt_meta = self.config.option_as_meta.unwrap_or(OptionAsMeta::Left);
        match validate_binding(&self.shortcuts, recorder.action, chord, opt_meta) {
            BindingCheck::Ok => {
                self.commit_shortcut_binding(recorder.action, Some(chord), None);
            }
            BindingCheck::Forbidden(reason) => {
                recorder.pending = Some(ShortcutPending::Forbidden(reason));
                self.settings.recorder = Some(recorder);
                self.request_redraw();
            }
            BindingCheck::Conflict(other) => {
                recorder.pending = Some(ShortcutPending::Conflict { chord, other });
                self.settings.recorder = Some(recorder);
                self.request_redraw();
            }
            BindingCheck::Warning(reason) => {
                recorder.pending = Some(ShortcutPending::Warning { chord, reason });
                self.settings.recorder = Some(recorder);
                self.request_redraw();
            }
        }
    }

    pub(super) fn confirm_shortcut_pending(&mut self) {
        let Some(recorder) = self.settings.recorder else {
            return;
        };
        match recorder.pending {
            Some(ShortcutPending::Conflict { chord, other }) => {
                self.commit_shortcut_binding(recorder.action, Some(chord), Some(other));
            }
            Some(ShortcutPending::Warning { chord, .. }) => {
                self.commit_shortcut_binding(recorder.action, Some(chord), None);
            }
            _ => {}
        }
    }

    pub(super) fn commit_shortcut_binding(
        &mut self,
        action: ShortcutAction,
        chord: Option<KeyChord>,
        clear_conflict: Option<ShortcutAction>,
    ) {
        let is_macos = cfg!(target_os = "macos");
        if let Some(other) = clear_conflict {
            apply_shortcut_override(&mut self.prefs, other, None, is_macos);
        }
        apply_shortcut_override(&mut self.prefs, action, chord, is_macos);
        self.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs));
        #[cfg(target_os = "macos")]
        {
            // 先刷新暂停态下的菜单与 Carbon 热键缓存，确保解除暂停时一步切到新绑定，不闪回旧值。
            crate::macos::update_menu_shortcuts(Arc::clone(&self.shortcuts));
            if action == ShortcutAction::ToggleQuickTerminal
                || clear_conflict == Some(ShortcutAction::ToggleQuickTerminal)
            {
                let _ = crate::macos::update_quick_hotkey(
                    self.shortcuts.chord(ShortcutAction::ToggleQuickTerminal),
                );
            }
        }
        self.cancel_shortcut_recording();
        self.schedule_prefs_save();
        self.shell.notify_config();
        self.request_redraw();
    }

    pub(super) fn reset_shortcut(&mut self, action: ShortcutAction) {
        self.cancel_shortcut_recording();
        let is_macos = cfg!(target_os = "macos");
        apply_shortcut_override(
            &mut self.prefs,
            action,
            action.default_chord_for(is_macos),
            is_macos,
        );
        self.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs));
        self.schedule_prefs_save();
        self.shell.notify_config();
        self.request_redraw();
    }

    pub(super) fn reset_all_shortcuts_action(&mut self) {
        self.cancel_shortcut_recording();
        reset_all_shortcuts(&mut self.prefs);
        self.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs));
        self.schedule_prefs_save();
        self.shell.notify_config();
        self.request_redraw();
    }

    pub(crate) fn close_settings(&mut self) {
        self.commit_active_settings_field();
        self.cancel_shortcut_recording();
        self.flush_pending_config_saves();
        if self.is_settings_window {
            self.should_close = true;
            return;
        }
        self.settings.close();
        self.restore_inline_agent_for_active_pane();
        self.ime.field_preedit.clear();
        self.settle_focus();
    }

    /// 安装、更新或卸载 `/usr/local/bin/tinc` 命令行入口；权限不足时自动弹出 macOS 系统授权对话框。
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_shell_command(&mut self) {
        use crate::shell_command::{self, Done, InstallStatus, Outcome};

        if self.settings.shell_command_busy {
            return;
        }
        let Some(placement) = shell_command::placement() else {
            return;
        };
        let installing = self.settings.shell_command_status != InstallStatus::Installed;
        let outcome = if installing {
            shell_command::install(&placement)
        } else {
            shell_command::uninstall(&placement)
        };
        if outcome == Outcome::Denied {
            self.settings.shell_command_busy = true;
            self.settings.shell_command_notice = None;
            let shell = self.shell.clone();
            let _ = std::thread::Builder::new()
                .name("tinc-shell-cmd".to_owned())
                .spawn(move || {
                    let outcome = shell_command::run_authorized(&placement, installing);
                    shell.notify_shell_command(Done { outcome });
                });
            self.request_redraw();
            return;
        }
        self.on_shell_command_done(Done { outcome: Some(outcome) });
    }

    /// 处理 `/usr/local/bin/tinc` 安装或卸载结果并刷新「关于」页状态与提示。
    #[cfg(target_os = "macos")]
    pub(crate) fn on_shell_command_done(&mut self, done: crate::shell_command::Done) {
        use crate::shell_command::{self, Outcome};

        self.settings.shell_command_busy = false;
        self.settings.shell_command_status = shell_command::current_status();
        self.settings.shell_command_notice = done.outcome.map(|outcome| match outcome {
            Outcome::Installed => (
                crate::i18n::tr("已安装至 /usr/local/bin/tinc", "Installed to /usr/local/bin/tinc")
                    .to_owned(),
                false,
            ),
            Outcome::Uninstalled => (
                crate::i18n::tr("已卸载 /usr/local/bin/tinc", "Uninstalled /usr/local/bin/tinc")
                    .to_owned(),
                false,
            ),
            Outcome::NotInstalled => (
                crate::i18n::tr("尚未安装 tinc 命令", "tinc command is not installed").to_owned(),
                false,
            ),
            Outcome::Occupied => (
                crate::i18n::tr(
                    "/usr/local/bin/tinc 已被其他程序占用",
                    "/usr/local/bin/tinc is already used by another program",
                )
                .to_owned(),
                true,
            ),
            Outcome::Denied => (
                crate::i18n::tr(
                    "权限不足，未能写入 /usr/local/bin",
                    "Permission denied writing to /usr/local/bin",
                )
                .to_owned(),
                true,
            ),
            Outcome::Failed(err) => (
                crate::i18n::tr_fmt!("操作失败：{err}", "Operation failed: {err}"),
                true,
            ),
        });
        self.request_redraw();
    }

    /// 在后台下载并安装（或更新）`herdr-core` 到 `~/.local/bin`。
    pub(super) fn install_herdr_core(&mut self) {
        if self.settings.hc_installing || !hc::can_install() {
            return;
        }
        self.settings.hc_installing = true;
        self.settings.hc_install_notice = None;
        hc::spawn_install(self.hc_config.clone(), self.hc_tx.clone(), Arc::clone(&self.wake));
        self.request_redraw();
    }


    fn on_key_link_hints(&mut self, event: &KeyEvent, cmd: bool) -> bool {
        let Some(active_id) = self.tabs.get(self.active).map(|t| t.id) else {
            self.link_hints = None;
            return false;
        };
        if self
            .link_hints
            .as_ref()
            .is_some_and(|s| s.pane_id != active_id)
        {
            self.link_hints = None;
            return false;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.link_hints = None;
                self.request_redraw();
                return true;
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(state) = &mut self.link_hints {
                    state.input.pop();
                    self.request_redraw();
                }
                return true;
            }
            _ => {}
        }
        if !cmd
            && !self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && let Some(ch) = key_base_char(event, self.modifiers)
            && ch.is_ascii_alphabetic()
        {
            let lower = ch.to_ascii_lowercase();
            enum HintOutcome {
                Match(LinkTarget, String),
                Prefix,
                Miss,
            }
            let outcome = if let Some(state) = &mut self.link_hints {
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
                    self.link_hints = None;
                    if self.modifiers.shift_key() {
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
                    self.link_hints = None;
                    self.request_redraw();
                }
            }
            return true;
        }
        self.link_hints = None;
        self.request_redraw();
        true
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
                if let Some((_, field)) = self.rename.as_deref_mut() {
                    let clip = self.clipboard.as_mut();
                    handle_field_key(field, event, self.modifiers, cmd, clip);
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
                self.step_find(!self.modifiers.shift_key());
            }
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown) => {
                let back = event.logical_key == Key::Named(NamedKey::ArrowUp);
                let changed = self
                    .find
                    .as_mut()
                    .is_some_and(|find| find.field.recall(back));
                if changed {
                    self.recompute_find();
                }
                self.reset_blink();
                self.request_redraw();
            }
            _ => {
                let mut changed = false;
                let _ = self.clipboard_mut();
                if let Some(find) = &mut self.find {
                    let before = find.field.text().to_owned();
                    let clip = self.clipboard.as_mut();
                    handle_field_key(&mut find.field, event, self.modifiers, cmd, clip);
                    changed = find.field.text() != before;
                }
                if changed {
                    self.recompute_find();
                }
                self.reset_blink();
                self.request_redraw();
            }
        }
    }

    pub(super) fn on_key_global_find(&mut self, event: &KeyEvent, cmd: bool) {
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
        if KeyChord::from_winit(event, self.modifiers)
            .is_some_and(|c| self.shortcuts.matches(ShortcutAction::GlobalFind, c))
        {
            self.close_global_find();
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.close_global_find(),
            Key::Named(NamedKey::Enter) => {
                if let Some(idx) = self
                    .global_find
                    .as_ref()
                    .filter(|g| !g.hits.is_empty())
                    .map(|g| g.selected.min(g.hits.len() - 1))
                {
                    self.jump_to_global_find_hit(idx);
                }
            }
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown) => {
                if let Some(gf) = &mut self.global_find
                    && !gf.hits.is_empty()
                {
                    let n = gf.hits.len();
                    let up = event.logical_key == Key::Named(NamedKey::ArrowUp);
                    gf.selected = if up {
                        (gf.selected + n - 1) % n
                    } else {
                        (gf.selected + 1) % n
                    };
                    if gf.selected < gf.scroll {
                        gf.scroll = gf.selected;
                    } else if gf.selected >= gf.scroll + find::GLOBAL_FIND_VISIBLE_ROWS {
                        gf.scroll = gf.selected + 1 - find::GLOBAL_FIND_VISIBLE_ROWS;
                    }
                    self.request_redraw();
                }
            }
            _ => {
                let mut changed = false;
                let _ = self.clipboard_mut();
                if let Some(gf) = &mut self.global_find {
                    let before = gf.field.text().to_owned();
                    let clip = self.clipboard.as_mut();
                    handle_field_key(&mut gf.field, event, self.modifiers, cmd, clip);
                    changed = gf.field.text() != before;
                }
                if changed {
                    self.recompute_global_find();
                }
                self.reset_blink();
                self.request_redraw();
            }
        }
    }

    pub(super) fn paste_clipboard(&mut self) {
        let Some((pane, modes, ended)) = self
            .tabs
            .get(self.active)
            .map(|t| (t.id, t.modes, t.ended.is_some()))
        else {
            return;
        };
        if self.crashed || ended {
            return;
        }
        let Some(cb) = self.clipboard_mut() else {
            return;
        };
        // 剪贴板里没有文字时（比如刚截的图）仍然走粘贴编码：开了括号粘贴的程序会收到空括号
        // 粘贴，借此知道用户按了粘贴并自己读系统剪贴板（如 Claude Code、Codex）；未开括号粘贴
        // 时编码为空，不会往终端写任何字节。
        let text = cb.get_text().unwrap_or_default();
        if self.paste_files_or_image(pane, text.is_empty()) {
            return;
        }
        let needs_confirm = if self.active_tab_broadcast().is_some() {
            self.tabs
                .get(self.active)
                .is_some_and(|t| t.panes().any(|p| input::paste_needs_confirm(&text, p.modes)))
        } else {
            input::paste_needs_confirm(&text, modes)
        };
        if needs_confirm {
            let lines = text.lines().count().max(2);
            self.open_confirm(
                crate::i18n::tr("确认粘贴多行内容？", "Paste multi-line content?").to_owned(),
                crate::i18n::tr_fmt!("剪贴板内容包含 {lines} 行，直接粘贴到终端可能会立即执行其中的命令。", "Clipboard contains {lines} lines. Pasting directly into the terminal may immediately execute commands."),
                crate::i18n::tr("粘贴", "Paste").to_owned(),
                false,
                ConfirmAction::Paste { pane, text },
            );
            return;
        }
        self.paste_text_to_active(&text);
    }

    pub(super) fn copy_selection(&mut self, clear: bool) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let tab_id = tab.id;
        match self.selected_text_for(tab, false) {
            Ok(Some(text)) => {
                if let Some(cb) = &mut self.clipboard {
                    let _ = cb.set_text(text);
                }
                if clear {
                    if self.rect_select == Some(tab_id) {
                        self.rect_select = None;
                    }
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.selection = None;
                        tab.clear_after_copy = false;
                    }
                    self.request_redraw();
                }
            }
            Ok(None) => {}
            Err(range) => {
                if clear && let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.clear_after_copy = true;
                }
                self.request_history(tab_id, range, ReqKind::Copy);
            }
        }
    }

    /// 处理输入法组字更新（`Ime::Preedit`）。
    pub fn on_ime_preedit(&mut self, text: &str, cursor: Option<(usize, usize)>) {
        if self.confirm.is_some() {
            return;
        }
        self.preedit_cursor = cursor;
        match self.focus {
            Focus::Terminal => {
                self.preedit.clear();
                self.preedit.push_str(text);
            }
            Focus::Find
            | Focus::GlobalFind
            | Focus::Rename
            | Focus::InlineAgent
            | Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs => {
                self.ime.field_preedit.clear();
                self.ime.field_preedit.push_str(text);
            }
            Focus::AgentPanel | Focus::ShortcutRecord => {}
        }
        self.reset_blink();
        self.request_redraw();
    }

    /// 处理输入法提交的文字（`Ime::Commit`）。
    pub fn on_ime_commit(&mut self, text: &str) {
        if self.confirm.is_some() {
            return;
        }
        self.preedit.clear();
        self.ime.field_preedit.clear();
        self.preedit_cursor = None;
        match self.focus {
            Focus::SettingsSearch => {
                self.settings.search.insert(text);
                self.settings.scroll = 0.0;
                self.reset_blink();
                self.request_redraw();
            }
            Focus::SettingsHcPath => {
                self.settings.hc_path.insert(text);
                self.reset_blink();
                self.request_redraw();
            }
            Focus::SettingsAgentArgs => {
                self.settings.agent_extra_args.insert(text);
                if !text.is_empty() {
                    self.settings.command_preview_copied = false;
                }
                self.reset_blink();
                self.request_redraw();
            }
            Focus::Rename => {
                if let Some((_, field)) = self.rename.as_deref_mut() {
                    field.insert(text);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::Find => {
                if let Some(find) = &mut self.find {
                    find.field.insert(text);
                    self.recompute_find();
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::GlobalFind => {
                if let Some(gf) = &mut self.global_find {
                    gf.field.insert(text);
                    self.recompute_global_find();
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::AgentPanel | Focus::ShortcutRecord => {}
            Focus::InlineAgent => {
                let empty = self
                    .inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.field.text().is_empty());
                if !self.has_custom_inline_agent_shortcut()
                    && super::inline_agent::should_escape_with_question(empty, true, text)
                {
                    self.escape_inline_agent_with_question();
                } else if let Some(prompt) = self.inline_agent.active.as_mut() {
                    prompt.field.insert(text);
                    self.reset_blink();
                    self.request_redraw();
                }
            }
            Focus::Terminal => {
                if !self.settings.open {
                    if super::inline_agent::is_inline_agent_trigger_text(text)
                        && self.can_trigger_inline_agent()
                    {
                        self.open_inline_agent();
                        return;
                    }
                    if self.confirm.is_none()
                        && super::inline_agent::is_vi_insert_trigger_text(text)
                        && let Some(tab) = self.tabs.get(self.active)
                        && !tab.modes.has(Modes::ALT_SCREEN)
                    {
                        self.inline_agent.clear_vi_esc(tab.id);
                    }
                    self.rect_select = None;
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.selection = None;
                    }
                    self.send_input(text.as_bytes().to_vec());
                }
            }
        }
    }

    /// 处理终端行内 `?` / `？` Agent 快捷指令输入框的键盘输入。
    fn on_key_inline_agent(&mut self, event: &KeyEvent, cmd: bool) {
        let m = self.modifiers;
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
            && shortcuts::KeyChord::from_winit(event, m)
                .is_some_and(|c| self.shortcuts.matches(ShortcutAction::OpenInlineAgent, c));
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
            && super::inline_agent::is_question_key_event(event)
        {
            self.escape_inline_agent_with_question();
            return;
        }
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
                if let Some(prompt) = self.inline_agent.active.as_mut() {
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
            if let Some(prompt) = self.inline_agent.active.as_mut()
                && !prompt.field.text().contains('\n')
                && prompt.field.recall(back)
            {
                self.reset_blink();
                self.request_redraw();
            }
            return;
        }
        let _ = self.clipboard_mut();
        let clip = self.clipboard.as_mut();
        if let Some(prompt) = self.inline_agent.active.as_mut() {
            handle_field_key(&mut prompt.field, event, self.modifiers, cmd, clip);
            self.reset_blink();
            self.request_redraw();
        }
    }
}

fn handle_field_key(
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

fn encode_key(
    event: &KeyEvent,
    m: ModifiersState,
    option_meta: bool,
    shift_enter_newline: bool,
    modes: Modes,
    keyboard: u8,
) -> Option<Vec<u8>> {
    let alt_meta = m.alt_key() && option_meta;
    let mods = Mods {
        shift: m.shift_key(),
        alt: alt_meta,
        ctrl: m.control_key(),
    };
    if shift_enter_newline
        && keyboard == 0
        && mods.shift
        && !mods.ctrl
        && !alt_meta
        && !m.super_key()
        && matches!(&event.logical_key, Key::Named(NamedKey::Enter))
    {
        return Some(b"\x1b[13;2u".to_vec());
    }
    let editing = !modes.has(Modes::ALT_SCREEN) && keyboard == 0;
    if cfg!(target_os = "macos") && m.super_key() {
        return match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) if editing => Some(vec![0x01]),
            Key::Named(NamedKey::ArrowRight) if editing => Some(vec![0x05]),
            Key::Named(NamedKey::Backspace) if editing => Some(vec![0x15]),
            _ => None,
        };
    }
    if alt_meta && !mods.ctrl && editing {
        match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) => return Some(b"\x1bb".to_vec()),
            Key::Named(NamedKey::ArrowRight) => return Some(b"\x1bf".to_vec()),
            Key::Named(NamedKey::Backspace) => return Some(b"\x1b\x7f".to_vec()),
            _ => {}
        }
    }
    let key = match &event.logical_key {
        Key::Named(NamedKey::Process) if mods.ctrl || mods.alt => {
            let c = key_base_char(event, m)?;
            let c = if mods.shift && keyboard == 0 {
                shifted(c)
            } else {
                c
            };
            TermKey::Char(c)
        }
        Key::Named(named) => match named {
            NamedKey::Enter => TermKey::Enter,
            NamedKey::Tab => TermKey::Tab,
            NamedKey::Backspace => TermKey::Backspace,
            NamedKey::Escape => TermKey::Escape,
            NamedKey::ArrowUp => TermKey::Up,
            NamedKey::ArrowDown => TermKey::Down,
            NamedKey::ArrowLeft => TermKey::Left,
            NamedKey::ArrowRight => TermKey::Right,
            NamedKey::Home => TermKey::Home,
            NamedKey::End => TermKey::End,
            NamedKey::PageUp => TermKey::PageUp,
            NamedKey::PageDown => TermKey::PageDown,
            NamedKey::Insert => TermKey::Insert,
            NamedKey::Delete => TermKey::Delete,
            NamedKey::Space if mods.ctrl || mods.alt => TermKey::Char(' '),
            NamedKey::Space => TermKey::Text(" "),
            NamedKey::F1 => TermKey::F(1),
            NamedKey::F2 => TermKey::F(2),
            NamedKey::F3 => TermKey::F(3),
            NamedKey::F4 => TermKey::F(4),
            NamedKey::F5 => TermKey::F(5),
            NamedKey::F6 => TermKey::F(6),
            NamedKey::F7 => TermKey::F(7),
            NamedKey::F8 => TermKey::F(8),
            NamedKey::F9 => TermKey::F(9),
            NamedKey::F10 => TermKey::F(10),
            NamedKey::F11 => TermKey::F(11),
            NamedKey::F12 => TermKey::F(12),
            _ => return None,
        },
        _ if mods.ctrl || mods.alt => {
            let c = key_base_char(event, m)?;
            let c = if mods.shift && keyboard == 0 {
                shifted(c)
            } else {
                c
            };
            TermKey::Char(c)
        }
        _ => {
            let text = event.text.as_deref()?;
            if text.chars().any(char::is_control) {
                return None;
            }
            let mut bytes = Vec::new();
            input::encode(TermKey::Text(text), mods, modes, keyboard, &mut bytes);
            return Some(bytes);
        }
    };
    let mut bytes = Vec::new();
    input::encode(key, mods, modes, keyboard, &mut bytes).then_some(bytes)
}

fn shifted(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        _ => c,
    }
}
