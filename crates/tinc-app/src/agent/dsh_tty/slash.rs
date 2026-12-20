//! `tinc dsh-tty` 交互斜杠命令（`/model`、`/thinking`、`/clear`、`/help`、`/quit`）与内联键盘选择器。

#![cfg(unix)]

use std::fmt::Write as _;
use std::sync::Arc;

use winc_config::Json;

use super::acp::{
    AcpBridge, PickerOption, format_model_label, list_effort_picker_options,
    list_model_picker_options, resolve_effort_value, resolve_model_value, set_acp_config_option,
};
use super::osc::{terminal_cols, truncate_display_width};
use super::ui::TerminalUI;

const MAX_PICKER_ROWS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SlashItem {
    pub(super) cmd: &'static str,
    pub(super) insert: &'static str,
    pub(super) desc: &'static str,
}

pub(super) const SLASH_COMMANDS: &[SlashItem] = &[
    SlashItem {
        cmd: "/model [name]",
        insert: "/model ",
        desc: "查看或切换当前 ACP 模型",
    },
    SlashItem {
        cmd: "/thinking [level]",
        insert: "/thinking ",
        desc: "查看或切换思考/推理强度",
    },
    SlashItem {
        cmd: "/clear",
        insert: "/clear",
        desc: "清屏并重绘输入区 (Ctrl-L)",
    },
    SlashItem {
        cmd: "/help",
        insert: "/help",
        desc: "显示快捷键与命令速查",
    },
    SlashItem {
        cmd: "/quit",
        insert: "/quit",
        desc: "关闭 ACP 会话并退出 (Ctrl-D)",
    },
];

pub(super) fn filter_slash_commands(input: &str) -> Vec<&'static SlashItem> {
    if !input.starts_with('/') || input.contains(char::is_whitespace) {
        return Vec::new();
    }
    let q = input.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|item| item.insert.trim().to_ascii_lowercase().starts_with(&q))
        .collect()
}

/// 内联键盘交互选择器（供 `/model` 与 `/thinking` 无参数调用时使用）。
pub(super) struct ActivePicker {
    config_id: &'static str,
    title: &'static str,
    kind_label: &'static str,
    pub(super) options: Vec<PickerOption>,
    pub(super) selected: usize,
}

impl ActivePicker {
    pub(super) fn new(
        config_id: &'static str,
        title: &'static str,
        kind_label: &'static str,
        options: Vec<PickerOption>,
    ) -> Self {
        let selected = options.iter().position(|o| o.is_current).unwrap_or(0);
        Self {
            config_id,
            title,
            kind_label,
            options,
            selected,
        }
    }

    pub(super) fn move_up(&mut self) {
        if !self.options.is_empty() {
            self.selected = (self.selected + self.options.len() - 1) % self.options.len();
        }
    }

    pub(super) fn move_down(&mut self) {
        if !self.options.is_empty() {
            self.selected = (self.selected + 1) % self.options.len();
        }
    }

    pub(super) fn visible_window(&self) -> (usize, usize) {
        let total = self.options.len();
        if total <= MAX_PICKER_ROWS {
            return (0, total);
        }
        let half = MAX_PICKER_ROWS / 2;
        let start = self
            .selected
            .saturating_sub(half)
            .min(total - MAX_PICKER_ROWS);
        (start, start + MAX_PICKER_ROWS)
    }

    /// 渲染内联键盘选择列表（保留原生回滚、按列宽截断防折行、支持长列表滚动窗口）。
    pub(super) fn redraw(&self, ui: &Arc<TerminalUI>) {
        let cols = terminal_cols();
        let row_budget = cols.saturating_sub(1);
        let total = self.options.len();
        let (start, end) = self.visible_window();

        let mut out = String::with_capacity(512);
        let head_meta = format!(" ({}/{total})", self.selected + 1);
        let _ = write!(
            out,
            "\x1b[?25l\r\x1b[J\x1b[1;36m◆ {}\x1b[0m\x1b[2m{}\x1b[0m",
            self.title,
            truncate_display_width(
                &head_meta,
                row_budget.saturating_sub(self.title.chars().count() + 2)
            )
        );

        let mut down_lines = 0usize;
        if start > 0 {
            down_lines += 1;
            let up_hint = truncate_display_width(
                &format!("↑ 还有 {start} 项"),
                row_budget.saturating_sub(2),
            );
            let _ = write!(out, "\n  \x1b[2m{up_hint}\x1b[0m");
        }

        for (idx, opt) in self.options.iter().enumerate().take(end).skip(start) {
            down_lines += 1;
            let cur_badge = if opt.is_current { " ●" } else { "" };
            let full_text = if opt.detail.is_empty() {
                format!("{}{cur_badge}", opt.label)
            } else {
                format!("{}{cur_badge}  {}", opt.label, opt.detail)
            };
            let fitted = truncate_display_width(&full_text, row_budget.saturating_sub(4));
            if idx == self.selected {
                let _ = write!(out, "\n  \x1b[1;36m▸ {fitted}\x1b[0m");
            } else if opt.is_current {
                let _ = write!(out, "\n    \x1b[32m{fitted}\x1b[0m");
            } else {
                let _ = write!(out, "\n    \x1b[2m{fitted}\x1b[0m");
            }
        }

        if end < total {
            down_lines += 1;
            let down_hint = truncate_display_width(
                &format!("↓ 还有 {} 项", total - end),
                row_budget.saturating_sub(2),
            );
            let _ = write!(out, "\n  \x1b[2m{down_hint}\x1b[0m");
        }

        down_lines += 1;
        out.push('\n');
        out.push_str(&TerminalUI::format_status_footer(
            "\x1b[36m",
            "● Select",
            8,
            " · ↑↓/j/k 选择 · Enter 确认 · Esc 取消",
            cols,
        ));
        let _ = write!(out, "\x1b[{down_lines}A\r");
        ui.write_stdout(&out);
    }

    pub(super) fn confirm(
        self,
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        session_id: &str,
        config_opts: &mut Vec<Json>,
    ) {
        ui.write_stdout("\r\x1b[J\x1b[?25h");
        if let Some(chosen) = self.options.get(self.selected) {
            if chosen.is_current {
                ui.print_line(&format!(
                    "\x1b[2m{} 保持为 {}\x1b[0m",
                    self.kind_label, chosen.label
                ));
            } else {
                apply_acp_config_option(
                    ui,
                    bridge,
                    session_id,
                    self.config_id,
                    self.kind_label,
                    &chosen.value,
                    Some(&chosen.label),
                    config_opts,
                );
            }
        }
        ui.emit_prompt();
    }
}

pub(super) enum SlashOutcome {
    NotHandled,
    Handled,
    OpenPicker(ActivePicker),
    Exit,
}

/// 统一应用 ACP 配置项变更、刷新底部微状态栏并输出结果（供 `/model`、`/thinking` 与内联选择器共用）。
#[allow(clippy::too_many_arguments)]
fn apply_acp_config_option(
    ui: &Arc<TerminalUI>,
    bridge: &Arc<AcpBridge>,
    session_id: &str,
    config_id: &str,
    kind_label: &str,
    value: &str,
    display_override: Option<&str>,
    config_opts: &mut Vec<Json>,
) {
    match set_acp_config_option(bridge, session_id, config_id, value, config_opts) {
        Ok(()) => {
            let model_label = format_model_label(config_opts);
            ui.set_status_model(&model_label);
            let shown = display_override.unwrap_or(&model_label);
            ui.print_line(&format!("\x1b[32m✓ {kind_label} → {shown}\x1b[0m"));
        }
        Err(err) => ui.print_line(&format!("\x1b[31m✗ {err}\x1b[0m")),
    }
}

/// 若有可选项则打开内联键盘选择器，否则输出空提示并重绘提示符。
fn open_picker_or_empty(
    ui: &Arc<TerminalUI>,
    config_id: &'static str,
    title: &'static str,
    kind_label: &'static str,
    options: Vec<PickerOption>,
    empty_msg: &str,
) -> SlashOutcome {
    if options.is_empty() {
        ui.print_line(empty_msg);
        ui.emit_prompt();
        SlashOutcome::Handled
    } else {
        SlashOutcome::OpenPicker(ActivePicker::new(config_id, title, kind_label, options))
    }
}

fn echo_slash_cmd(ui: &Arc<TerminalUI>, trimmed: &str) {
    ui.write_stdout(&format!("\r\x1b[J\x1b[1;36m❯\x1b[0m \x1b[2m{trimmed}\x1b[0m\n"));
}

/// 处理本地交互斜杠命令（`/help`、`/?`、`/clear`、`/model`、`/thinking`、`/quit`、`/exit`）。
pub(super) fn handle_slash_command(
    text: &str,
    ui: &Arc<TerminalUI>,
    bridge: &Arc<AcpBridge>,
    session_id: &str,
    config_opts: &mut Vec<Json>,
) -> SlashOutcome {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return SlashOutcome::NotHandled;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).unwrap_or("");

    match cmd.to_ascii_lowercase().as_str() {
        "/quit" | "/exit" if arg.is_empty() => {
            ui.write_stdout("\r\x1b[J\n");
            SlashOutcome::Exit
        }
        "/help" | "/?" => {
            echo_slash_cmd(ui, trimmed);
            let mut help = String::from("\x1b[1;36mCommands:\x1b[0m\n");
            for item in SLASH_COMMANDS {
                let _ = writeln!(help, "  {:<18} {}", item.cmd, item.desc);
            }
            help.push_str(
                "\x1b[1;36mEditing:\x1b[0m\n  \
                 ←/→  Ctrl-A/E  Alt-←/→  ↑/↓ 历史/菜单  Tab 补全  Ctrl-W/K/U  Ctrl-C 取消",
            );
            ui.print_line(&help);
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/clear" => {
            ui.write_stdout("\x1b[2J\x1b[H");
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/model" => {
            echo_slash_cmd(ui, trimmed);
            if arg.is_empty() {
                return open_picker_or_empty(
                    ui,
                    "model",
                    "Model",
                    "model",
                    list_model_picker_options(config_opts),
                    "No selectable models advertised by ACP session.",
                );
            }
            match resolve_model_value(config_opts, arg) {
                Ok(val) => apply_acp_config_option(
                    ui,
                    bridge,
                    session_id,
                    "model",
                    "model",
                    &val,
                    None,
                    config_opts,
                ),
                Err(err) => ui.print_line(&format!("\x1b[31m✗ {err}\x1b[0m")),
            }
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/thinking" => {
            echo_slash_cmd(ui, trimmed);
            if arg.is_empty() {
                return open_picker_or_empty(
                    ui,
                    "reasoning_effort",
                    "Thinking",
                    "thinking",
                    list_effort_picker_options(config_opts),
                    "Active model does not expose reasoning_effort.",
                );
            }
            match resolve_effort_value(config_opts, arg) {
                Ok(val) => apply_acp_config_option(
                    ui,
                    bridge,
                    session_id,
                    "reasoning_effort",
                    "thinking",
                    &val,
                    Some(&val),
                    config_opts,
                ),
                Err(err) => ui.print_line(&format!("\x1b[31m✗ {err}\x1b[0m")),
            }
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        _ => SlashOutcome::NotHandled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_slash_commands_matches_prefixes_and_ignores_args() {
        assert_eq!(filter_slash_commands("/").len(), SLASH_COMMANDS.len());
        let m = filter_slash_commands("/m");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].insert, "/model ");
        let t = filter_slash_commands("/t");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].insert, "/thinking ");
        assert!(filter_slash_commands("/model deepseek").is_empty());
        assert!(filter_slash_commands("hello").is_empty());
    }

    #[test]
    fn active_picker_wraps_navigation_and_scrolls_long_option_lists() {
        let options: Vec<PickerOption> = (0..12)
            .map(|i| PickerOption {
                value: format!("m{i}"),
                label: format!("provider/model-{i}"),
                detail: String::new(),
                is_current: i == 5,
            })
            .collect();
        let mut picker = ActivePicker::new("model", "Model", "model", options);
        assert_eq!(picker.selected, 5);
        assert_eq!(picker.visible_window(), (1, 9));

        picker.move_down();
        assert_eq!(picker.selected, 6);
        picker.selected = 0;
        picker.move_up();
        assert_eq!(picker.selected, 11);
        assert_eq!(picker.visible_window(), (4, 12));
        picker.move_down();
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.visible_window(), (0, 8));
    }
}
