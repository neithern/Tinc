//! 键盘快捷键、IME 输入法、剪贴板、文件拖入与命令块操作。

use super::*;

impl TincApp {
    /// 处理从 Finder 拖入的文件或目录路径：本地粘贴转义路径，SSH 终端自动上传远端并粘贴远端路径。
    pub fn on_dropped_file(&mut self, path: &Path) {
        if self.is_settings_window {
            return;
        }
        self.handle_dropped_file(path);
    }

    /// 处理修饰键状态变化：更新 `hover_link` 与 `option_side`。
    pub fn on_modifiers_changed(&mut self, state: ModifiersState) {
        self.modifiers = state;
        if !state.alt_key() {
            self.option_side = (false, false);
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

    pub(super) fn scroll_from_thumb(&mut self, y: f32) {
        let pane_rect = self.active_pane_rect();
        let view = self.grid_rect_for(pane_rect);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let max_scroll = tab.max_scroll();
            if max_scroll == 0 || view.h <= 1.0 {
                return;
            }
            let frac = ((y - view.y) / view.h).clamp(0.0, 1.0);
            tab.scroll = ((1.0 - frac) * max_scroll as f32).round() as usize;
            tab.scroll_frac = 0.0;
            tab.clamp_scroll();
        }
        self.fetch_missing_history();
        self.request_redraw();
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
                Key::Named(NamedKey::Enter | NamedKey::Space) => match confirm.focused {
                    ConfirmHit::Confirm => self.accept_confirm(),
                    ConfirmHit::Cancel => self.dismiss_confirm(),
                },
                Key::Named(NamedKey::Escape) => self.dismiss_confirm(),
                _ => {}
            }
            return;
        }
        if cmd && key_base_char(event, m) == Some(',') {
            if self.is_settings_window || self.settings.open {
                self.close_settings();
            } else {
                (self.open_settings_cb)(None);
            }
            self.request_redraw();
            return;
        }
        if self.settings.open {
            if cmd && let Some(ch) = key_base_char(event, m) {
                match ch {
                    'w' if self.is_settings_window => {
                        self.close_settings();
                        return;
                    }
                    '=' | '+' => {
                        self.step_zoom(Some(true));
                        return;
                    }
                    '-' => {
                        self.step_zoom(Some(false));
                        return;
                    }
                    '0' => {
                        self.step_zoom(None);
                        return;
                    }
                    _ => {}
                }
            }
            if event.logical_key == Key::Named(NamedKey::Escape) {
                if self.focus == Focus::SettingsSearch && !self.ime.field_preedit.is_empty() {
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
            if cmd {
                if self.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else {
                    self.set_focus(Focus::Terminal);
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

        // 滚回历史快捷键：Shift+PgUp/PgDn（整页）、⌥+PgUp/PgDn（半页）、Shift/⌘+Home/End（到顶/到底）。
        if !m.control_key()
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            let (pos, limit) = tab.scroll_position();
            let not_alt = !tab.modes.has(Modes::ALT_SCREEN);
            let handled = match &event.logical_key {
                Key::Named(NamedKey::PageUp) | Key::Named(NamedKey::PageDown)
                    if !cmd
                        && ((m.shift_key() && !m.alt_key())
                            || (m.alt_key() && !m.shift_key() && not_alt && limit > 0.0)) =>
                {
                    let dir = if matches!(&event.logical_key, Key::Named(NamedKey::PageUp)) {
                        1.0
                    } else {
                        -1.0
                    };
                    let step = if m.alt_key() {
                        f64::from((tab.grid_rows() / 2).max(1) as u32)
                    } else {
                        f64::from(tab.grid_rows().saturating_sub(1).max(1) as u32)
                    };
                    tab.set_scroll_position(pos + dir * step);
                    true
                }
                Key::Named(NamedKey::Home) | Key::Named(NamedKey::End)
                    if limit > 0.0
                        && !m.alt_key()
                        && ((cmd && !m.shift_key()) || (m.shift_key() && !cmd && not_alt)) =>
                {
                    let target = if matches!(&event.logical_key, Key::Named(NamedKey::Home)) {
                        limit
                    } else {
                        0.0
                    };
                    tab.set_scroll_position(target);
                    true
                }
                _ => false,
            };
            if handled {
                self.fetch_missing_history();
                self.request_redraw();
                return;
            }
        }

        if cmd {
            match &event.logical_key {
                Key::Named(NamedKey::ArrowLeft) if m.alt_key() && m.control_key() => {
                    self.resize_active_pane(layout::SplitAxis::Horizontal, -0.05);
                    return;
                }
                Key::Named(NamedKey::ArrowRight) if m.alt_key() && m.control_key() => {
                    self.resize_active_pane(layout::SplitAxis::Horizontal, 0.05);
                    return;
                }
                Key::Named(NamedKey::ArrowUp) if m.alt_key() && m.control_key() => {
                    self.resize_active_pane(layout::SplitAxis::Vertical, -0.05);
                    return;
                }
                Key::Named(NamedKey::ArrowDown) if m.alt_key() && m.control_key() => {
                    self.resize_active_pane(layout::SplitAxis::Vertical, 0.05);
                    return;
                }
                Key::Named(NamedKey::ArrowLeft) if m.alt_key() => {
                    self.focus_pane_dir(PaneDir::Left);
                    return;
                }
                Key::Named(NamedKey::ArrowRight) if m.alt_key() => {
                    self.focus_pane_dir(PaneDir::Right);
                    return;
                }
                Key::Named(NamedKey::ArrowUp) if m.alt_key() => {
                    self.focus_pane_dir(PaneDir::Up);
                    return;
                }
                Key::Named(NamedKey::ArrowDown) if m.alt_key() => {
                    self.focus_pane_dir(PaneDir::Down);
                    return;
                }
                Key::Named(NamedKey::Enter) if m.shift_key() => {
                    self.toggle_zoom_pane();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.jump_block(true);
                    return;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    self.jump_block(false);
                    return;
                }
                _ => {
                    if let Some(ch) = key_base_char(event, m) {
                        match ch {
                            'n' => {
                                (self.open_window)();
                                return;
                            }
                            't' if m.shift_key() => {
                                self.reopen_closed_tab();
                                return;
                            }
                            't' => {
                                self.new_tab(self.active_cwd());
                                return;
                            }
                            'w' if m.shift_key() => {
                                self.request_close_window();
                                return;
                            }
                            'w' => {
                                self.close_active_pane();
                                return;
                            }
                            'd' if m.shift_key() && m.control_key() => {
                                if let Some(tab) = self.tabs.get(self.active) {
                                    let pane_id = tab.id;
                                    self.detach_pane_to_tab(self.active, pane_id);
                                }
                                return;
                            }
                            'd' if m.shift_key() => {
                                self.split_active_tab_down();
                                return;
                            }
                            'd' => {
                                self.split_active_tab();
                                return;
                            }
                            'i' if m.alt_key() => {
                                self.toggle_broadcast_input();
                                return;
                            }
                            'f' if m.shift_key() => {
                                self.open_global_find();
                                return;
                            }
                            'f' => {
                                self.open_find();
                                return;
                            }
                            'u' if m.shift_key() => {
                                self.enter_link_hint_mode();
                                return;
                            }
                            'a' if m.shift_key() => {
                                self.toggle_agent_panel();
                                return;
                            }
                            'l' if m.shift_key() => {
                                self.toggle_lock_active_pane();
                                return;
                            }
                            'e' if m.shift_key() => {
                                self.send_to_agent_auto();
                                return;
                            }
                            'e' => {
                                self.open_find_with_selection();
                                return;
                            }
                            'a' => {
                                self.rect_select = None;
                                if let Some(tab) = self.tabs.get_mut(self.active) {
                                    tab.select_all();
                                    self.request_redraw();
                                }
                                return;
                            }
                            'v' => {
                                self.paste_clipboard();
                                return;
                            }
                            'c' => {
                                self.copy_selection(false);
                                return;
                            }
                            'k' => {
                                if let (Some(client), Some(tab)) =
                                    (&self.client, self.tabs.get(self.active))
                                {
                                    client.send(&ToHelper::Clear { tab: tab.id });
                                }
                                return;
                            }
                            'o' if m.alt_key() => {
                                self.swap_pane_next();
                                return;
                            }
                            '=' if m.alt_key() => {
                                self.equalize_splits();
                                return;
                            }
                            '=' | '+' => {
                                self.step_zoom(Some(true));
                                return;
                            }
                            '-' => {
                                self.step_zoom(Some(false));
                                return;
                            }
                            '0' => {
                                self.step_zoom(None);
                                return;
                            }
                            '1'..='9' if !m.alt_key() => {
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
                            '[' if m.alt_key() => {
                                self.fold_active_block(true);
                                return;
                            }
                            ']' if m.alt_key() => {
                                self.fold_active_block(false);
                                return;
                            }
                            '[' if m.shift_key() => {
                                self.cycle_tab(false);
                                return;
                            }
                            ']' if m.shift_key() => {
                                self.cycle_tab(true);
                                return;
                            }
                            '.' if m.shift_key() => {
                                let _ = self.jump_next_attention();
                                return;
                            }
                            '[' => {
                                self.cycle_pane(false);
                                return;
                            }
                            ']' => {
                                self.cycle_pane(true);
                                return;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let Some(tab) = self.tabs.get(self.active) else {
            return;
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
            let (modes, keyboard) = (tab.modes, tab.keyboard);
            if let Some(bytes) = encode_key(event, m, option_meta, shift_enter_newline, modes, keyboard) {
                self.rect_select = None;
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.selection = None;
                }
                self.send_input(bytes);
            }
        }
    }

    /// 打开设置界面：主窗口委托外壳聚焦单例设置窗口，独立设置窗口则直接激活并按需探测「集成」页。
    pub(super) fn open_settings(&mut self) {
        if !self.is_settings_window {
            (self.open_settings_cb)(None);
            return;
        }
        self.dismiss_tooltip();
        self.settings.open();
        if self.settings.page == settings::Page::Integration {
            self.spawn_settings_probe(true, false);
        }
    }

    /// 切换独立设置窗口的目标页面并刷新视图（用于快捷键/关于入口聚焦单例设置窗口）。
    pub(crate) fn open_settings_page(&mut self, page: Option<settings::Page>) {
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

    pub(crate) fn close_settings(&mut self) {
        self.flush_pending_config_saves();
        if self.is_settings_window {
            self.should_close = true;
            return;
        }
        self.settings.close();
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
            let notify = Arc::clone(&self.notify_shell_command);
            let _ = std::thread::Builder::new()
                .name("tinc-shell-cmd".to_owned())
                .spawn(move || {
                    let outcome = shell_command::run_authorized(&placement, installing);
                    notify(Done { outcome });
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
                if crate::i18n::is_en() {
                    format!("Operation failed: {err}")
                } else if crate::i18n::is_zh_hant() {
                    format!("操作失敗：{err}")
                } else {
                    format!("操作失败：{err}")
                },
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
                if let Some((_, field)) = &mut self.rename {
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
        if cmd && self.modifiers.shift_key() && key_base_char(event, self.modifiers) == Some('f') {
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
                if crate::i18n::is_en() {
                    format!("Clipboard contains {lines} lines. Pasting directly into the terminal may immediately execute commands.")
                } else if crate::i18n::is_zh_hant() {
                    format!("剪貼簿內容包含 {lines} 行，直接貼上到終端機可能會立即執行其中的命令。")
                } else {
                    format!("剪贴板内容包含 {lines} 行，直接粘贴到终端可能会立即执行其中的命令。")
                },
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
            Focus::Find | Focus::GlobalFind | Focus::Rename | Focus::SettingsSearch => {
                self.ime.field_preedit.clear();
                self.ime.field_preedit.push_str(text);
            }
            Focus::AgentPanel => {}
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
            Focus::Rename => {
                if let Some((_, field)) = &mut self.rename {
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
            Focus::AgentPanel => {}
            Focus::Terminal => {
                if !self.settings.open {
                    self.rect_select = None;
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.selection = None;
                    }
                    self.send_input(text.as_bytes().to_vec());
                }
            }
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

/// 提取快捷键/控制键的基准 ASCII 字符；非拉丁布局或输入法拦截（`NamedKey::Process`）时回退物理键位（对齐 Winc `c570efdf`）。
fn key_base_char(event: &KeyEvent, m: ModifiersState) -> Option<char> {
    if let Some(ch) = latin_char(&event.key_without_modifiers()) {
        return Some(ch);
    }
    let alt_gr = cfg!(windows) && m.control_key() && m.alt_key();
    if matches!(event.logical_key, Key::Named(NamedKey::Process)) {
        let ime_shortcut = m.control_key()
            || m.super_key()
            || (cfg!(not(target_os = "macos")) && m.alt_key() && !alt_gr);
        if !ime_shortcut {
            return None;
        }
        return us_char(&event.physical_key);
    }
    if (m.control_key() || m.alt_key() || m.super_key()) && !alt_gr {
        return us_char(&event.physical_key);
    }
    None
}

fn latin_char(key: &Key) -> Option<char> {
    let Key::Character(c) = key else {
        return None;
    };
    let ch = c.chars().next()?;
    (ch.is_ascii() && c.chars().count() == 1).then(|| ch.to_ascii_lowercase())
}

fn us_char(code: &PhysicalKey) -> Option<char> {
    let PhysicalKey::Code(code) = code else {
        return None;
    };
    Some(match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        KeyCode::Digit0 => '0',
        KeyCode::Minus => '-',
        KeyCode::Equal => '=',
        KeyCode::BracketLeft => '[',
        KeyCode::BracketRight => ']',
        KeyCode::Backslash => '\\',
        KeyCode::Semicolon => ';',
        KeyCode::Quote => '\'',
        KeyCode::Comma => ',',
        KeyCode::Period => '.',
        KeyCode::Slash => '/',
        KeyCode::Backquote => '`',
        _ => return None,
    })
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
