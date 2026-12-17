//! 窗口内非阻塞确认浮层（替代 `NSAlert::runModal`，避免 `winit` 回调重入）。

use super::*;
use crate::i18n::tr;

/// 窗口内非阻塞确认浮层点确认后要执行的动作。
#[derive(Debug, Clone)]
pub(crate) enum ConfirmAction {
    /// 关闭指定编号的单个终端窗格。
    ClosePane(u16),
    /// 关闭包含指定窗格编号列表的整个标签。
    ClosePanes(Vec<u16>),
    /// 关闭当前窗口。
    CloseWindow,
    /// 确认粘贴多行文本到指定窗格。
    Paste { pane: u16, text: String },
    /// 确认运行通过 `⌘+点击` 触发的可执行文件。
    OpenExecutable(PathBuf),
    /// 确认将终端 `?` 快捷指令权限模式切换为「全部允许」。
    EnableAgentAllowAll,
}

/// 确认浮层内可点击的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmHit {
    /// 确认按钮。
    Confirm,
    /// 取消按钮。
    Cancel,
}

/// 窗口内非阻塞确认浮层状态（替代 `NSAlert::runModal`，避免 `winit` 回调重入）。
#[derive(Debug, Clone)]
pub(crate) struct ConfirmDialog {
    /// 标题主句。
    pub title: String,
    /// 辅助说明。
    pub detail: String,
    /// 确认按钮文案。
    pub action_label: String,
    /// 是否为危险操作（关闭运行中终端时用错误色突出）。
    pub destructive: bool,
    /// 确认后执行的动作。
    pub action: ConfirmAction,
    /// 当前悬停按钮。
    pub hover: Option<ConfirmHit>,
    /// 当前键盘焦点按钮（危险操作默认 `Cancel`，防止误按回车直接强杀）。
    pub focused: ConfirmHit,
    /// 本帧绘制的确认按钮区域。
    pub confirm_rect: Rect,
    /// 本帧绘制的取消按钮区域。
    pub cancel_rect: Rect,
}

impl ConfirmDialog {
    /// 命中测试确认浮层内的按钮。
    pub(crate) fn hit_at(&self, x: f32, y: f32) -> Option<ConfirmHit> {
        if self.confirm_rect.contains(x, y) {
            Some(ConfirmHit::Confirm)
        } else if self.cancel_rect.contains(x, y) {
            Some(ConfirmHit::Cancel)
        } else {
            None
        }
    }
}

impl TincApp {
    /// 打开窗口内非阻塞确认浮层（替代 `NSAlert::runModal`，避免 `winit` 回调重入）。
    pub(super) fn open_confirm(
        &mut self,
        title: String,
        detail: String,
        action_label: String,
        destructive: bool,
        action: ConfirmAction,
    ) {
        self.dismiss_tooltip();
        self.dismiss_popover(false);
        self.preedit.clear();
        self.preedit_cursor = None;
        self.ime.field_preedit.clear();
        if self.ime_allowed != Some(false) {
            self.ime_allowed = Some(false);
            if let Some(window) = &self.window {
                window.set_ime_allowed(false);
            }
        }
        self.confirm = Some(Box::new(ConfirmDialog {
            title,
            detail,
            action_label,
            destructive,
            action,
            hover: None,
            focused: if destructive {
                ConfirmHit::Cancel
            } else {
                ConfirmHit::Confirm
            },
            confirm_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            cancel_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        }));
        self.update_cursor_icon();
        self.request_redraw();
    }

    /// 弹出「全部允许」权限模式的安全确认浮层（用户确认后再生效）。
    pub(super) fn confirm_agent_allow_all(&mut self) {
        self.open_confirm(
            tr(
                "启用「全部允许」权限模式？",
                "Enable \"Allow All\" Permission Mode?",
            )
            .to_owned(),
            tr(
                "将跳过安全沙箱与操作确认，允许 Agent 直接修改文件并执行任意命令。仅建议在可信环境中使用。",
                "This bypasses safety sandboxes and confirmation prompts, allowing the agent to edit files and run arbitrary commands. Use only in trusted environments.",
            )
            .to_owned(),
            tr("确认启用", "Enable Anyway").to_owned(),
            true,
            ConfirmAction::EnableAgentAllowAll,
        );
    }

    /// 取消并关闭当前确认浮层。
    pub(super) fn dismiss_confirm(&mut self) {
        if self.confirm.take().is_some() {
            self.update_cursor_icon();
            self.request_redraw();
        }
    }

    /// 确认并执行当前确认浮层挂起的动作。
    pub(super) fn accept_confirm(&mut self) {
        let Some(dialog) = self.confirm.take() else {
            return;
        };
        self.update_cursor_icon();
        self.request_redraw();
        match dialog.action {
            ConfirmAction::ClosePane(id) => self.close_pane_by_id(id),
            ConfirmAction::ClosePanes(ids) => {
                for id in ids {
                    self.close_pane_by_id(id);
                }
            }
            ConfirmAction::CloseWindow => {
                self.save_state();
                self.should_close = true;
            }
            ConfirmAction::Paste { pane, text } => {
                if self.active_tab_broadcast().is_some() && self.is_pane_in_active_tab(pane) {
                    self.paste_text_to_active(&text);
                } else {
                    let modes = self.pane_by_id(pane).map(|p| p.modes);
                    if let Some(modes) = modes {
                        let mut bytes = Vec::new();
                        input::paste(&text, modes, &mut bytes);
                        if !bytes.is_empty() {
                            self.reset_blink();
                            self.send_bytes_to_pane(pane, bytes);
                            self.request_redraw_with(perf::RedrawCause::Input);
                        }
                    }
                }
            }
            ConfirmAction::OpenExecutable(path) => {
                open_paths_with_system(&[path]);
            }
            ConfirmAction::EnableAgentAllowAll => {
                if self.prefs.inline_agent_permission
                    != crate::agent_setup::AgentPermissionMode::AllowAll
                {
                    self.prefs.inline_agent_permission =
                        crate::agent_setup::AgentPermissionMode::AllowAll;
                    self.apply_prefs_change(false);
                }
            }
        }
    }

}
