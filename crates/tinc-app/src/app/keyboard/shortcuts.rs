//! 快捷键动作分发、终端优先让出判定与快捷键录制/提交/重置流程。

use crate::app::*;
use crate::app::shortcuts::{
    BindingCheck, KeyChord, KeySpec, ModMask, ShortcutAction, ShortcutPending, ShortcutRecorder,
    apply_shortcut_override, reset_all_shortcuts, validate_binding,
};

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
    /// 终端应用优先是否在当前终端焦点下生效（macOS 的 Cmd 组合键不参与让出）。
    pub(super) fn terminal_application_priority_active(&self) -> bool {
        self.config.terminal_application_priority == Some(true)
            && self.focus == Focus::Terminal
            && !self.settings.open
            && self.settings.recorder.is_none()
            && self.window_host.confirm.is_none()
            && self.window_host.popup_menu.is_none()
    }

    /// 纯 Ctrl+字母若绑定为 Copy：仅在存在可见有效选区且未开启「选中即复制」时消费，
    /// 否则把控制字符交还给终端程序。
    pub(in crate::app) fn terminal_copy_shortcut_yields(&self, chord: KeyChord) -> bool {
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
    pub(in crate::app) fn terminal_application_priority_yields_action(
        &self,
        action: ShortcutAction,
        m: winit::keyboard::ModifiersState,
    ) -> bool {
        self.terminal_application_priority_active()
            && !(cfg!(target_os = "macos") && m.super_key())
            && !shortcuts::is_reserved_in_application_priority(action)
    }

    /// 当前普通按键/兜底快捷键是否应让给终端程序（非 macOS Cmd）。
    pub(in crate::app) fn terminal_application_priority_yields_key(
        &self,
        m: winit::keyboard::ModifiersState,
    ) -> bool {
        self.terminal_application_priority_active()
            && !(cfg!(target_os = "macos") && m.super_key())
    }

    /// 执行由 `ShortcutMap` 命中的快捷键动作；返回 `false` 表示当前终端状态不消费该键（透传 PTY）。
    pub(in crate::app) fn execute_shortcut_action(&mut self, action: ShortcutAction) -> bool {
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
                if self.tabs_state.agent_panel.open
                    && self.tabs_state.agent_panel.pending_payload.is_none()
                {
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
                if let Some(tab_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id)
                {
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

    /// 进入快捷键录制态：关闭输入法并暂停 macOS 顶部菜单加速键与 Carbon 全局热键。
    pub(in crate::app) fn start_shortcut_recording(&mut self, action: ShortcutAction) {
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

    pub(super) fn on_key_shortcut_record(&mut self, event: &KeyEvent) {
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

    pub(in crate::app) fn confirm_shortcut_pending(&mut self) {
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

    pub(in crate::app) fn commit_shortcut_binding(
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
        self.prefs_state.shortcuts =
            Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        #[cfg(target_os = "macos")]
        {
            // 先刷新暂停态下的菜单与 Carbon 热键缓存，确保解除暂停时一步切到新绑定，不闪回旧值。
            crate::macos::update_menu_shortcuts(Arc::clone(&self.prefs_state.shortcuts));
            if action == ShortcutAction::ToggleQuickTerminal
                || clear_conflict == Some(ShortcutAction::ToggleQuickTerminal)
            {
                let _ = crate::macos::update_quick_hotkey(
                    self.prefs_state
                        .shortcuts
                        .chord(ShortcutAction::ToggleQuickTerminal),
                );
            }
        }
        self.cancel_shortcut_recording();
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
    }

    pub(in crate::app) fn reset_shortcut(&mut self, action: ShortcutAction) {
        self.cancel_shortcut_recording();
        let is_macos = cfg!(target_os = "macos");
        apply_shortcut_override(
            &mut self.prefs_state.prefs,
            action,
            action.default_chord_for(is_macos),
            is_macos,
        );
        self.prefs_state.shortcuts =
            Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
    }

    pub(in crate::app) fn reset_all_shortcuts_action(&mut self) {
        self.cancel_shortcut_recording();
        reset_all_shortcuts(&mut self.prefs_state.prefs);
        self.prefs_state.shortcuts =
            Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs_state.prefs));
        self.schedule_prefs_save();
        self.notify_settings_changed();
        self.request_redraw();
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
        let ctrl_shift_c = KeyChord::new(ModMask::CTRL.union(ModMask::SHIFT), KeySpec::Char(b'c'));
        assert!(!copy_control_shortcut_yields(ctrl_shift_c, true, false, false));
    }
}
