//! 键盘快捷键、IME 输入法、剪贴板、文件拖入与命令块操作。

use super::*;
use super::shortcuts::{
    BindingCheck, KeyChord, KeySpec, ModMask, ShortcutAction, ShortcutPending, ShortcutRecorder,
    ShortcutScope, apply_shortcut_override, key_base_char, reset_all_shortcuts, validate_binding,
};

mod encode;
mod on_key;

/// 设置页键盘导航是否应在当前焦点下让位给 IME：文本输入框正在组字时，
/// Tab / 方向键 / Enter 等交给字段与输入法处理，避免导航抢键清空 `field_preedit`。
fn settings_keyboard_nav_yields_to_ime(focus: Focus, field_preedit: &str) -> bool {
    matches!(focus, Focus::SettingsField(_)) && !field_preedit.is_empty()
}

/// 该设置命中项是否随正文滚动（导航栏 / 搜索框 / 配置按钮等固定 chrome 不参与）。
fn settings_keyboard_hit_is_scrollable(hit: settings::Hit) -> bool {
    !matches!(
        hit,
        settings::Hit::Close
            | settings::Hit::Backdrop
            | settings::Hit::Search
            | settings::Hit::Page(_)
            | settings::Hit::OpenConfig
            | settings::Hit::Card
    )
}

/// 计算把键盘焦点保持在视口内并为相邻方向露出后续项的滚动目标。
/// 前向把当前项移到正文顶部附近，后向移到底部附近；同时受 `max_scroll` 限制。
fn settings_keyboard_scroll_target(
    rect: Rect,
    body_top: f32,
    body_bottom: f32,
    scroll: f32,
    max_scroll: f32,
    forward: bool,
) -> f32 {
    if forward {
        let max_delta = (max_scroll - scroll).max(0.0);
        if max_delta <= 0.5 {
            return scroll;
        }
        let desired = rect.y - body_top;
        let delta = if desired > 1.0 {
            desired
        } else {
            (rect.h * 0.5).max(12.0)
        };
        (scroll + delta.min(max_delta)).min(max_scroll)
    } else {
        if scroll <= 0.5 {
            return scroll;
        }
        let desired = body_bottom - rect.bottom();
        let delta = if desired > 1.0 {
            desired
        } else {
            (rect.h * 0.5).max(12.0)
        };
        (scroll - delta.min(scroll)).max(0.0)
    }
}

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

/// 判断纯 `Ctrl+字母` 的 Copy 快捷键是否应让给终端程序：
/// 仅终端焦点、存在可见有效选区且未开启「选中即复制」时才消费。
fn copy_control_shortcut_yields(
    chord: KeyChord,
    terminal_focus: bool,
    has_selection: bool,
    copy_on_select: bool,
) -> bool {
    if !terminal_focus
        || chord.mods != ModMask::CTRL
        || !matches!(chord.key, KeySpec::Char(c) if c.is_ascii_alphabetic())
    {
        return false;
    }
    !has_selection || copy_on_select
}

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
            && !self.in_agent_sidebar(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1)
        {
            let link = if self.tabs_state.header_state.hover_state.hover.is_none()
                && self.tabs_state.header_state.hover_state.hover_split.is_none()
                && !self.tabs_state.header_state.hover_state.hover_sticky
                && self.tabs_state.header_state.hover_state.hover_band.is_none()
            {
                self.link_at(self.pointer.input_state.mouse.0, self.pointer.input_state.mouse.1)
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
        let ui_state::TabNumberHints::Armed(due) =
            self.tabs_state.header_state.tab_number_hints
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

    /// 在按键事件到达时独立记录左/右 Option 键的按下与松开状态（对齐 Winc）。
    pub fn track_option_side(&mut self, event: &KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        match event.physical_key {
            PhysicalKey::Code(KeyCode::AltLeft) => self.pointer.input_state.option_side.0 = pressed,
            PhysicalKey::Code(KeyCode::AltRight) => self.pointer.input_state.option_side.1 = pressed,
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

    /// 折叠或展开当前命令块（优先选区/跳转定位所在块，否则取最后一个带输出的块）。
    pub(super) fn fold_active_block(&mut self, folded: bool) {
        let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) else {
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
        let Some(text) = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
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
        let Some((tab_id, missing)) = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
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
        let Some(cmd) = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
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
        let Some(pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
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
            shift: self.pointer.input_state.modifiers.shift_key(),
            alt: self.pointer.input_state.modifiers.alt_key(),
            ctrl: self.pointer.input_state.modifiers.control_key(),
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
        let bytes = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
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
            && !matches!(self.focus, Focus::SettingsField(_) | Focus::ShortcutRecord)
    }

    /// 将文本字段焦点映射为对应的设置命中项，供 Tab 从输入框无缝进入键盘导航。
    fn settings_field_focus_hit(&self) -> Option<settings::Hit> {
        match self.focus {
            Focus::SettingsField(field) => Some(field.hit()),
            _ => None,
        }
    }

    /// 在可操作的命中项之间循环键盘焦点；到可见边界且还有滚动余量时先滚动正文并保留
    /// 当前焦点（下一次 Tab/方向键即可进入新露出的项）。搜索态只循环结果命中项。
    fn cycle_settings_keyboard_focus(&mut self, forward: bool, hint: Option<settings::Hit>) {
        let search_results_only = self.settings.searching();
        let mut choices: Vec<settings::Hit> = Vec::new();
        for &(_, hit) in &self.settings.hits {
            if settings::is_keyboard_navigable(hit)
                && (!search_results_only || settings::is_keyboard_result_hit(hit))
                && !choices.contains(&hit)
            {
                choices.push(hit);
            }
        }
        if choices.is_empty() {
            self.settings.keyboard_hit = None;
            return;
        }
        // 文本输入框仍是当前焦点时以其对应的命中项为准，忽略之前可能残留的键盘焦点。
        let current = hint
            .or(self.settings.keyboard_hit)
            .and_then(|hit| choices.iter().position(|choice| *choice == hit));
        // 到可见项边界且正文还能滚动时，先把当前焦点移到视口边缘附近以露出后续项；
        // 下一次 Tab / ↑↓ 即可进入新出现的控件，而不是跳回导航栏。
        if let Some(index) = current {
            let current_hit = choices[index];
            let has_content_in_direction = if forward {
                choices[index + 1..]
                    .iter()
                    .any(|hit| settings_keyboard_hit_is_scrollable(*hit))
            } else {
                choices[..index]
                    .iter()
                    .any(|hit| settings_keyboard_hit_is_scrollable(*hit))
            };
            if !has_content_in_direction
                && settings_keyboard_hit_is_scrollable(current_hit)
                && self.scroll_settings_keyboard_focus(forward)
            {
                return;
            }
        }
        if let Some(next) = settings::step_keyboard_index(current, choices.len(), forward) {
            self.settings.keyboard_hit = Some(choices[next]);
        }
    }

    /// 设置正文的可见纵向范围（复用设置视图共享几何，覆盖独立窗口圆角主列表与浮层卡片）。
    fn settings_body_y_bounds(&self) -> (f32, f32) {
        crate::view::settings_body_y_bounds(self)
    }

    /// 在键盘焦点位于正文边界时滚动设置正文；返回是否实际发生了滚动。
    fn scroll_settings_keyboard_focus(&mut self, forward: bool) -> bool {
        let Some(hit) = self.settings.keyboard_hit else {
            return false;
        };
        let Some(&(rect, _)) = self.settings.hits.iter().find(|(_, h)| *h == hit) else {
            return false;
        };
        let (top, bottom) = self.settings_body_y_bounds();
        let target = settings_keyboard_scroll_target(
            rect,
            top,
            bottom,
            self.settings.scroll,
            self.settings.max_scroll,
            forward,
        );
        if (target - self.settings.scroll).abs() <= 0.5 {
            return false;
        }
        self.settings.scroll = target;
        true
    }

    /// PageUp/PageDown：滚动一屏正文，并保留/重定位键盘焦点，避免滚动后焦点丢失。
    fn scroll_settings_keyboard_page(&mut self, forward: bool) {
        let old_scroll = self.settings.scroll;
        let delta = if forward { 240.0 } else { -240.0 };
        let next = (old_scroll + delta).clamp(0.0, self.settings.max_scroll);
        let moved = next - old_scroll;
        if moved.abs() <= 0.5 {
            return;
        }
        self.settings.scroll = next;
        let Some(current) = self.settings.keyboard_hit else {
            return;
        };
        if !settings_keyboard_hit_is_scrollable(current) {
            return;
        }
        let (top, bottom) = self.settings_body_y_bounds();
        let visible_after_scroll = |rect: Rect| {
            let y = rect.y - moved;
            y < bottom - 0.5 && y + rect.h > top + 0.5
        };
        if self
            .settings
            .hits
            .iter()
            .any(|(rect, hit)| *hit == current && visible_after_scroll(*rect))
        {
            return;
        }
        let mut best: Option<(f32, settings::Hit)> = None;
        for &(rect, hit) in &self.settings.hits {
            if !settings_keyboard_hit_is_scrollable(hit) || !visible_after_scroll(rect) {
                continue;
            }
            let y = rect.y - moved;
            if best.is_none_or(|(best_y, _)| if forward { y < best_y } else { y > best_y }) {
                best = Some((y, hit));
            }
        }
        self.settings.keyboard_hit = best.map(|(_, hit)| hit);
    }

    /// 用当前命中项复用鼠标点击后的效果分发，确保键盘与鼠标走同一套设置操作；
    /// 键盘路径不伪造鼠标 Pressed，避免写入 `pointer.drag` / 点击计数。
    fn activate_settings_keyboard_focus(&mut self, hit: settings::Hit) -> bool {
        if !self.settings.hits.iter().any(|(_, candidate)| *candidate == hit) {
            return false;
        }
        // 键盘激活与鼠标左键点击共用命中后的效果分发，但不伪造鼠标 Pressed：
        // 不调用 `next_click_count`，也不进入 `click_field` 写入 `pointer.drag = Drag::Field`。
        self.dismiss_tooltip();
        if settings::is_keyboard_navigable(hit) {
            self.settings.keyboard_hit = Some(hit);
        }
        self.apply_settings_hit_effect(hit, None);
        true
    }

    /// 终端应用优先是否在当前终端焦点下生效（macOS 的 Cmd 组合键不参与让出）。
    fn terminal_application_priority_active(&self) -> bool {
        self.config.terminal_application_priority == Some(true)
            && self.focus == Focus::Terminal
            && !self.settings.open
            && self.settings.recorder.is_none()
            && self.window_host.confirm.is_none()
            && self.window_host.popup_menu.is_none()
    }

    /// 纯 Ctrl+字母若绑定为 Copy：仅在存在可见有效选区且未开启「选中即复制」时消费，
    /// 否则把控制字符交还给终端程序。
    pub(super) fn terminal_copy_shortcut_yields(&self, chord: KeyChord) -> bool {
        let has_selection = self
            .tabs_state
            .tabs
            .get(self.tabs_state.active)
            .is_some_and(|tab| self.has_selection_for(tab));
        copy_control_shortcut_yields(
            chord,
            self.focus == Focus::Terminal,
            has_selection,
            self.config.terminal_copy_on_select == Some(true),
        )
    }

    /// 当前快捷键动作是否应让给终端程序（非保留动作且非 macOS Cmd）。
    pub(super) fn terminal_application_priority_yields_action(
        &self,
        action: ShortcutAction,
        m: winit::keyboard::ModifiersState,
    ) -> bool {
        self.terminal_application_priority_active()
            && !(cfg!(target_os = "macos") && m.super_key())
            && !shortcuts::is_reserved_in_application_priority(action)
    }

    /// 当前普通按键/兜底快捷键是否应让给终端程序（非 macOS Cmd）。
    pub(super) fn terminal_application_priority_yields_key(
        &self,
        m: winit::keyboard::ModifiersState,
    ) -> bool {
        self.terminal_application_priority_active()
            && !(cfg!(target_os = "macos") && m.super_key())
    }

    /// 执行由 `ShortcutMap` 命中的快捷键动作；返回 `false` 表示当前终端状态不消费该键（透传 PTY）。
    pub(super) fn execute_shortcut_action(&mut self, action: ShortcutAction) -> bool {
        match action {
            ShortcutAction::OpenSettings => {
                if self.window_host.flags.is_settings_window || self.settings.open {
                    self.close_settings();
                } else {
                    self.window_host.shell.open_settings(None);
                }
                self.request_redraw();
            }
            ShortcutAction::NewWindow => self.window_host.shell.open_window(),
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
                if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
                    let pane_id = tab.id;
                    self.detach_pane_to_tab(self.tabs_state.active, pane_id);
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
                if self.tabs_state.agent_panel.open && self.tabs_state.agent_panel.pending_payload.is_none() {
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
                if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                    tab.select_all();
                    self.request_redraw();
                }
            }
            ShortcutAction::Clear => {
                if let Some(tab_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
                    self.send_to_pane_transport(tab_id, &ToHelper::Clear { tab: tab_id });
                }
            }
            ShortcutAction::Find => self.open_find(),
            ShortcutAction::GlobalFind => self.open_global_find(),
            ShortcutAction::ShowCommands => self.open_command_palette(),
            ShortcutAction::QuickOpenDir => self.open_quick_dir(),
            ShortcutAction::UseSelectionForFind => self.open_find_with_selection(),
            ShortcutAction::PrevBlock => self.jump_block(true),
            ShortcutAction::NextBlock => self.jump_block(false),
            ShortcutAction::FoldOutput => self.fold_active_block(true),
            ShortcutAction::UnfoldOutput => self.fold_active_block(false),
            ShortcutAction::ScrollPageUp | ShortcutAction::ScrollPageDown => {
                let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) else {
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
                self.request_scroll_redraw(perf::RedrawCause::Input);
            }
            ShortcutAction::ScrollHalfPageUp | ShortcutAction::ScrollHalfPageDown => {
                let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) else {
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
                self.request_scroll_redraw(perf::RedrawCause::Input);
            }
            ShortcutAction::ScrollToTop | ShortcutAction::ScrollToBottom => {
                let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) else {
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
                self.request_scroll_redraw(perf::RedrawCause::Input);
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
        if !self.window_host.flags.is_settings_window {
            self.window_host.shell.open_settings(None);
            return;
        }
        self.dismiss_tooltip();
        self.stash_inline_agent_for_switch();
        self.settings.open();
        self.settings
            .agent_extra_args
            .set_text(&self.prefs_state.prefs.inline_agent_extra_args);
        self.settings
            .terminal_font_features
            .set_text(self.config.terminal_font_features.as_deref().unwrap_or(""));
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
        if let Some(page) = page {
            if page == settings::Page::About {
                self.settings.search.set_text("");
            }
            self.settings.page = page;
            self.settings.scroll = 0.0;
        }
        self.open_settings();
        self.set_focus(Focus::Terminal);
        self.request_redraw();
    }

    /// 在后台线程异步刷新设置「集成」页所需的守护进程与系统集成状态。
    pub(super) fn spawn_settings_probe(&mut self, clear_notices: bool, force: bool) {
        self.settings.spawn_integration_probe(
            Arc::clone(&self.window_host.wake),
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
        self.ime.allowed = Some(false);
        if let Some(window) = &self.window_host.window {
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
        self.ime.allowed = None;
        #[cfg(target_os = "macos")]
        {
            crate::macos::suspend_menu_shortcuts(false);
            if let Err(status) = crate::macos::suspend_quick_hotkey(false) {
                self.show_notice_level(
                    NoticeLevel::Warning,
                    crate::i18n::tr_fmt!(
                        "全局快捷键注册失败（{status}），可能已被占用",
                        "Failed to register global shortcut ({status}); may already be in use"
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
        let m = self.pointer.input_state.modifiers;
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
        match validate_binding(&self.prefs_state.shortcuts, recorder.action, chord, opt_meta) {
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
            apply_shortcut_override(&mut self.prefs_state.prefs, other, None, is_macos);
        }
        apply_shortcut_override(&mut self.prefs_state.prefs, action, chord, is_macos);
        self.prefs_state.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        #[cfg(target_os = "macos")]
        {
            // 先刷新暂停态下的菜单与 Carbon 热键缓存，确保解除暂停时一步切到新绑定，不闪回旧值。
            crate::macos::update_menu_shortcuts(Arc::clone(&self.prefs_state.shortcuts));
            if action == ShortcutAction::ToggleQuickTerminal
                || clear_conflict == Some(ShortcutAction::ToggleQuickTerminal)
            {
                let _ = crate::macos::update_quick_hotkey(
                    self.prefs_state.shortcuts.chord(ShortcutAction::ToggleQuickTerminal),
                );
            }
        }
        self.cancel_shortcut_recording();
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
    }

    pub(super) fn reset_shortcut(&mut self, action: ShortcutAction) {
        self.cancel_shortcut_recording();
        let is_macos = cfg!(target_os = "macos");
        apply_shortcut_override(
            &mut self.prefs_state.prefs,
            action,
            action.default_chord_for(is_macos),
            is_macos,
        );
        self.prefs_state.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
    }

    pub(super) fn reset_all_shortcuts_action(&mut self) {
        self.cancel_shortcut_recording();
        reset_all_shortcuts(&mut self.prefs_state.prefs);
        self.prefs_state.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
    }

    pub(crate) fn close_settings(&mut self) {
        self.commit_active_settings_field();
        self.cancel_shortcut_recording();
        self.flush_pending_config_saves();
        if self.window_host.flags.is_settings_window {
            self.window_host.flags.should_close = true;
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
            let shell = self.window_host.shell.clone();
            let _ = crate::worker::run_blocking(move || {
                let outcome = shell_command::run_authorized(&placement, installing);
                shell.notify_shell_command(Done { outcome });
            });
            self.request_redraw();
            return;
        }
        self.on_shell_command_done(Done { outcome: Some(outcome) });
    }

    /// 处理命令行入口安装或卸载结果并刷新「集成」页状态与提示。
    #[cfg(target_os = "macos")]
    pub(crate) fn on_shell_command_done(&mut self, done: crate::shell_command::Done) {
        use crate::shell_command::{self, Outcome};

        self.settings.shell_command_busy = false;
        self.settings.shell_command_status = shell_command::current_status();
        self.settings.shell_command_notice = done.outcome.map(|outcome| match outcome {
            Outcome::Installed => (
                crate::i18n::tr("已安装至 /usr/local/bin/tinc", "Installed to /usr/local/bin/tinc").to_owned(),
                false,
            ),
            Outcome::Uninstalled => (
                crate::i18n::tr("已卸载 /usr/local/bin/tinc", "Uninstalled /usr/local/bin/tinc").to_owned(),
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

    fn on_key_link_hints(&mut self, event: &KeyEvent, cmd: bool) -> bool {
        let Some(active_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            self.tabs_state.header_state.hover_state.link_hints = None;
            return false;
        };
        if self
            .tabs_state.header_state.hover_state.link_hints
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
            let outcome = if let Some(state) = &mut self.tabs_state.header_state.hover_state.link_hints {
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
                    .tabs_state.search_state.find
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
                    handle_field_key(&mut find.field, event, self.pointer.input_state.modifiers, cmd, clip);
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

    pub(super) fn paste_clipboard(&mut self) {
        let Some((pane, modes, ended)) = self
            .tabs_state.tabs
            .get(self.tabs_state.active)
            .map(|t| (t.id, t.modes, t.ended.is_some()))
        else {
            return;
        };
        if self.window_host.flags.crashed || ended {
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
            self.tabs_state.tabs
                .get(self.tabs_state.active)
                .is_some_and(|t| t.panes().any(|p| input::paste_needs_confirm(&text, p.modes)))
        } else {
            input::paste_needs_confirm(&text, modes)
        };
        if needs_confirm {
            let lines = text.lines().count().max(2);
            // 换行可能直接执行命令：标记 destructive 让默认焦点落在「取消」，防止回车/空格误确认粘贴。
            self.open_confirm(
                crate::i18n::tr("确认粘贴多行内容？", "Paste multi-line content?").to_owned(),
                crate::i18n::tr_fmt!("剪贴板内容包含 {lines} 行，直接粘贴到终端可能会立即执行其中的命令。", "Clipboard contains {lines} lines. Pasting directly into the terminal may immediately execute commands."),
                crate::i18n::tr("粘贴", "Paste").to_owned(),
                true,
                ConfirmAction::Paste { pane, text },
            );
            return;
        }
        self.paste_text_to_active(&text);
    }

    pub(super) fn copy_selection(&mut self, clear: bool) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let tab_id = tab.id;
        match self.selected_text_for(tab, false) {
            Ok(Some(text)) => {
                if let Some(cb) = self.clipboard_mut() {
                    let _ = cb.set_text(text);
                }
                if clear {
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.selection = None;
                        tab.clear_after_copy = false;
                    }
                    self.request_redraw();
                }
            }
            Ok(None) => {
                if clear {
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.selection = None;
                        tab.clear_after_copy = false;
                    }
                    self.request_redraw();
                }
            }
            Err(range) => {
                if clear && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                    tab.clear_after_copy = true;
                }
                self.request_history(tab_id, range, ReqKind::Copy);
            }
        }
    }

    /// 将当前终端选区同步写入 Linux Primary Selection（供鼠标中键粘贴）。
    #[cfg(target_os = "linux")]
    pub(super) fn sync_primary_selection(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if let Ok(Some(text)) = self.selected_text_for(tab, false)
            && !text.is_empty()
            && let Some(cb) = self.clipboard_mut()
        {
            let _ = cb.set_primary_text(text);
        }
    }

    /// 从 Linux Primary Selection 粘贴文本到当前终端（鼠标中键）。
    #[cfg(target_os = "linux")]
    pub(super) fn paste_primary_selection(&mut self) {
        if self.settings.open || self.window_host.confirm.is_some() {
            return;
        }
        let text = self
            .clipboard_mut()
            .and_then(|cb| cb.get_primary_text().ok())
            .unwrap_or_default();
        if !text.is_empty() {
            self.paste_text_to_active(&text);
        }
    }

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
    pub(super) fn on_settings_field_edited(&mut self, field: settings::SettingsTextField) {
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
                    .tabs_state.agent_panel.inline_agent
                    .active
                    .as_ref()
                    .is_some_and(|p| p.field.text().is_empty());
                if !self.has_custom_inline_agent_shortcut()
                    && super::inline_agent::should_escape_with_question(empty, true, text)
                {
                    self.escape_inline_agent_with_question();
                } else if let Some(prompt) = self.tabs_state.agent_panel.inline_agent.active.as_mut() {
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
                    if super::inline_agent::is_inline_agent_trigger_text(text)
                        && self.can_trigger_inline_agent()
                    {
                        self.open_inline_agent();
                        return;
                    }
                    if self.window_host.confirm.is_none()
                        && super::inline_agent::is_vi_insert_trigger_text(text)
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

    /// 处理终端行内 `?` / `？` Agent 快捷指令输入框的键盘输入。
    fn on_key_inline_agent(&mut self, event: &KeyEvent, cmd: bool) {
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
            && shortcuts::KeyChord::from_winit(event, m)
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
            .tabs_state.agent_panel.inline_agent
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

#[cfg(test)]
mod settings_keyboard_ime_tests {
    use super::{
        settings_keyboard_hit_is_scrollable, settings_keyboard_nav_yields_to_ime,
        settings_keyboard_scroll_target,
    };
    use crate::app::Focus;
    use cpui_render::Rect;

    #[test]
    fn settings_keyboard_nav_yields_to_ime_only_for_composing_text_fields() {
        for focus in [
            Focus::SettingsField(crate::app::settings::SettingsTextField::Search),
            Focus::SettingsField(crate::app::settings::SettingsTextField::AgentExtraArgs),
            Focus::SettingsField(crate::app::settings::SettingsTextField::TerminalFontFeatures),
        ] {
            assert!(settings_keyboard_nav_yields_to_ime(focus, "ni"));
            assert!(!settings_keyboard_nav_yields_to_ime(focus, ""));
        }
        for focus in [
            Focus::Terminal,
            Focus::ShortcutRecord,
            Focus::AgentPanel,
            Focus::Find,
        ] {
            assert!(!settings_keyboard_nav_yields_to_ime(focus, "ni"));
        }
    }

    #[test]
    fn settings_keyboard_scroll_target_brings_focus_to_viewport_edge() {
        let rect = Rect::new(0.0, 400.0, 100.0, 40.0);
        // 前向：把焦点顶部滚到正文顶部（52），并受 max_scroll 限制。
        assert_eq!(settings_keyboard_scroll_target(rect, 52.0, 560.0, 0.0, 1000.0, true), 348.0);
        assert_eq!(settings_keyboard_scroll_target(rect, 52.0, 560.0, 0.0, 100.0, true), 100.0);
        assert_eq!(settings_keyboard_scroll_target(rect, 52.0, 560.0, 100.0, 100.0, true), 100.0);

        // 后向：把焦点底部滚到正文底部附近；滚动到顶后不能继续上滚。
        let lower = Rect::new(0.0, 300.0, 100.0, 40.0);
        assert_eq!(settings_keyboard_scroll_target(lower, 52.0, 560.0, 500.0, 1000.0, false), 280.0);
        assert_eq!(settings_keyboard_scroll_target(lower, 52.0, 560.0, 0.0, 1000.0, false), 0.0);

        // 已贴边时用半个可见高度回退，保证当前项仍留有可见部分以继续接收焦点。
        let edge = Rect::new(0.0, 52.0, 100.0, 40.0);
        assert_eq!(settings_keyboard_scroll_target(edge, 52.0, 560.0, 0.0, 500.0, true), 20.0);
    }

    #[test]
    fn settings_keyboard_scroll_classification_keeps_chrome_fixed() {
        assert!(!settings_keyboard_hit_is_scrollable(crate::app::settings::Hit::Search));
        assert!(!settings_keyboard_hit_is_scrollable(crate::app::settings::Hit::Page(
            crate::app::settings::Page::Agent
        )));
        assert!(!settings_keyboard_hit_is_scrollable(crate::app::settings::Hit::OpenConfig));
        assert!(settings_keyboard_hit_is_scrollable(crate::app::settings::Hit::CopyOnSelect));
        assert!(settings_keyboard_hit_is_scrollable(crate::app::settings::Hit::InlineAgentContinue));
    }
}

#[cfg(test)]
mod shortcut_copy_gating_tests {
    use super::{KeyChord, KeySpec, ModMask, copy_control_shortcut_yields};

    #[test]
    fn ctrl_letter_copy_yields_without_visible_selection_or_with_copy_on_select() {
        let ctrl_c = KeyChord::new(ModMask::CTRL, KeySpec::Char(b'c'));
        assert!(copy_control_shortcut_yields(ctrl_c, true, false, false));
        assert!(!copy_control_shortcut_yields(ctrl_c, true, true, false));
        assert!(copy_control_shortcut_yields(ctrl_c, true, true, true));
        assert!(!copy_control_shortcut_yields(ctrl_c, false, false, false));
        let cmd_c = KeyChord::new(ModMask::SUPER, KeySpec::Char(b'c'));
        assert!(!copy_control_shortcut_yields(cmd_c, true, false, false));
        let ctrl_shift_c = KeyChord::new(
            ModMask::CTRL.union(ModMask::SHIFT),
            KeySpec::Char(b'c'),
        );
        assert!(!copy_control_shortcut_yields(ctrl_shift_c, true, false, false));
    }
}
