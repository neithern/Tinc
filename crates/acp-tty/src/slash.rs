//! `acp-tty` 交互斜杠命令（`/new`、`/model`、`/thinking`、`/approve`、`/clear`、`/help`、`/quit`）与内联键盘选择器。

#![cfg(unix)]

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use winc_json::Json;

use super::acp::{
    AcpBridge, PickerOption, create_session, format_model_label, list_effort_picker_options,
    list_model_picker_options, resolve_effort_value, resolve_model_value, set_acp_config_option,
};
use super::i18n::{tr, tr_fmt};
use super::osc::{display_width, sanitize_inline, terminal_cols, truncate_display_width};
use super::ui::{RemoteSlashCommand, TerminalUI};

/// 交互式会话上下文（供 `/new` 重建会话、`/skills` 扫描与 `!cmd` 本地命令共用）。
pub(super) struct SessionContext {
    pub(super) agent_id: String,
    pub(super) cwd: PathBuf,
    pub(super) default_title: String,
    pub(super) tinc_mcp_bin: Option<PathBuf>,
}

const MAX_PICKER_ROWS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SlashItem {
    pub(super) cmd: &'static str,
    pub(super) insert: &'static str,
    pub(super) desc_zh: &'static str,
    pub(super) desc_en: &'static str,
}

impl SlashItem {
    pub(super) fn desc(&self) -> &'static str {
        tr(self.desc_zh, self.desc_en)
    }
}

pub(super) const SLASH_COMMANDS: &[SlashItem] = &[
    SlashItem {
        cmd: "/new",
        insert: "/new",
        desc_zh: "新建 ACP 会话（重置上下文）",
        desc_en: "Start a new ACP session (reset context)",
    },
    SlashItem {
        cmd: "/model [name]",
        insert: "/model ",
        desc_zh: "查看或切换当前 ACP 模型",
        desc_en: "View or switch the active ACP model",
    },
    SlashItem {
        cmd: "/thinking [level]",
        insert: "/thinking ",
        desc_zh: "查看或切换思考/推理强度",
        desc_en: "View or switch reasoning effort",
    },
    SlashItem {
        cmd: "/skills [name]",
        insert: "/skills",
        desc_zh: "浏览或调用本地 Skill",
        desc_en: "Browse or invoke a local Skill",
    },
    SlashItem {
        cmd: "/approve [on|off]",
        insert: "/approve",
        desc_zh: "切换会话内自动审批工具调用",
        desc_en: "Toggle auto-approval for tool calls",
    },
    SlashItem {
        cmd: "/clear",
        insert: "/clear",
        desc_zh: "清屏并重绘输入区 (Ctrl-L)",
        desc_en: "Clear screen and redraw input (Ctrl-L)",
    },
    SlashItem {
        cmd: "/help",
        insert: "/help",
        desc_zh: "显示快捷键与命令速查",
        desc_en: "Show shortcuts and command reference",
    },
    SlashItem {
        cmd: "/quit",
        insert: "/quit",
        desc_zh: "关闭 ACP 会话并退出 (Ctrl-D)",
        desc_en: "Close ACP session and exit (Ctrl-D)",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlashEntry {
    pub(super) cmd: String,
    pub(super) insert: String,
    pub(super) desc: String,
}

pub(super) fn scrolling_window(selected: usize, total: usize, max_rows: usize) -> (usize, usize) {
    if total <= max_rows {
        return (0, total);
    }
    let start = selected
        .saturating_sub(max_rows / 2)
        .min(total - max_rows);
    (start, start + max_rows)
}

fn is_builtin_slash_cmd(full: &str) -> bool {
    SLASH_COMMANDS
        .iter()
        .any(|b| b.insert.trim().eq_ignore_ascii_case(full))
}

fn format_remote_cmd_label(full: &str, hint: Option<&str>) -> String {
    match hint {
        Some(h) if h.starts_with('[') || h.starts_with('<') => format!("{full} {h}"),
        Some(h) => format!("{full} <{h}>"),
        None => full.to_owned(),
    }
}

pub(super) fn filter_slash_commands(
    input: &str,
    remote: &[RemoteSlashCommand],
) -> Vec<SlashEntry> {
    if !input.starts_with('/') || input.contains(char::is_whitespace) {
        return Vec::new();
    }
    let q = input.to_ascii_lowercase();
    let mut out: Vec<SlashEntry> = SLASH_COMMANDS
        .iter()
        .filter(|item| item.insert.trim().to_ascii_lowercase().starts_with(&q))
        .map(|item| SlashEntry {
            cmd: item.cmd.to_owned(),
            insert: item.insert.to_owned(),
            desc: item.desc().to_owned(),
        })
        .collect();

    for rc in remote {
        let full = format!("/{}", rc.name);
        let full_lower = full.to_ascii_lowercase();
        if !full_lower.starts_with(&q) {
            continue;
        }
        // 内置 TUI 控制命令优先，避免与服务端同名命令冲突或重复显示。
        if is_builtin_slash_cmd(&full)
            || out
                .iter()
                .any(|e| e.insert.trim().eq_ignore_ascii_case(&full))
        {
            continue;
        }
        let cmd = format_remote_cmd_label(&full, rc.input_hint.as_deref());
        let insert = if rc.input_hint.is_some() {
            format!("{full} ")
        } else {
            full
        };
        let desc = if rc.desc.is_empty() {
            tr("ACP 服务端命令", "ACP server command").to_owned()
        } else {
            rc.desc.clone()
        };
        out.push(SlashEntry { cmd, insert, desc });
    }
    out
}

enum PickerKind {
    ConfigOption {
        config_id: &'static str,
        kind_label: &'static str,
    },
    Skill,
}

/// 内联键盘交互选择器（供 `/model`、`/thinking` 与 `/skills` 共用）。
pub(super) struct ActivePicker {
    kind: PickerKind,
    title: &'static str,
    pub(super) options: Vec<PickerOption>,
    pub(super) selected: usize,
}

impl ActivePicker {
    pub(super) fn new_config(
        config_id: &'static str,
        title: &'static str,
        kind_label: &'static str,
        options: Vec<PickerOption>,
    ) -> Self {
        let selected = options.iter().position(|o| o.is_current).unwrap_or(0);
        Self {
            kind: PickerKind::ConfigOption {
                config_id,
                kind_label,
            },
            title,
            options,
            selected,
        }
    }

    pub(super) fn new_skills(options: Vec<PickerOption>) -> Self {
        Self {
            kind: PickerKind::Skill,
            title: tr("技能", "Skills"),
            options,
            selected: 0,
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
        scrolling_window(self.selected, self.options.len(), MAX_PICKER_ROWS)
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
                row_budget.saturating_sub(display_width(self.title) + 2)
            )
        );

        let mut down_lines = 0usize;
        if start > 0 {
            down_lines += 1;
            let up_hint = truncate_display_width(
                &tr_fmt!("↑ 还有 {start} 项", "↑ {start} more"),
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
            let full_text = sanitize_inline(&full_text);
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
            let remain = total - end;
            let down_hint = truncate_display_width(
                &tr_fmt!("↓ 还有 {remain} 项", "↓ {remain} more"),
                row_budget.saturating_sub(2),
            );
            let _ = write!(out, "\n  \x1b[2m{down_hint}\x1b[0m");
        }

        down_lines += 1;
        out.push('\n');
        out.push_str(&TerminalUI::format_status_footer(
            "\x1b[36m",
            tr("● 选择", "● Select"),
            tr(
                " · ↑↓/j/k 选择 · Enter 确认 · Esc 取消",
                " · ↑↓/j/k select · Enter confirm · Esc cancel",
            ),
            cols,
        ));
        let _ = write!(out, "\x1b[{down_lines}A\r");
        ui.write_stdout(&out);
    }

    /// 确认当前选择；若为 Skill 选择器，返回需回填到输入区的提示词前缀。
    pub(super) fn confirm(
        self,
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        session_id: &str,
        config_opts: &mut Vec<Json>,
    ) -> Option<String> {
        ui.write_stdout("\r\x1b[J\x1b[?25h");
        let chosen = self.options.get(self.selected);
        match self.kind {
            PickerKind::ConfigOption {
                config_id,
                kind_label,
            } => {
                if let Some(chosen) = chosen {
                    if chosen.is_current {
                        let shown = sanitize_inline(&chosen.label);
                        ui.print_line(&tr_fmt!(
                            "\x1b[2m{kind_label} 保持为 {shown}\x1b[0m",
                            "\x1b[2m{kind_label} unchanged: {shown}\x1b[0m"
                        ));
                    } else {
                        apply_acp_config_option(
                            ui,
                            bridge,
                            session_id,
                            config_id,
                            kind_label,
                            &chosen.value,
                            Some(&chosen.label),
                            config_opts,
                        );
                    }
                }
                ui.emit_prompt();
                None
            }
            PickerKind::Skill => {
                ui.emit_prompt();
                chosen.map(|opt| format_skill_prefill(&opt.label, &opt.value))
            }
        }
    }
}

pub(super) enum SlashOutcome {
    NotHandled,
    Handled,
    OpenPicker(ActivePicker),
    Prefill(String),
    Exit,
}

fn format_skill_prefill(name: &str, path: &str) -> String {
    tr_fmt!(
        "使用 skill {name} ({path}): ",
        "Use skill {name} ({path}): "
    )
}

/// 按当前 Agent ID 返回其用户级 `skills` 相对 `$HOME` 路径段。
fn user_skill_dir_for_agent(agent_id: &str) -> Option<&'static [&'static str]> {
    match agent_id.to_ascii_lowercase().as_str() {
        "dsh" | "deepseek" => Some(&[".dsh", "skills"]),
        "claude-acp" | "claude" => Some(&[".claude", "skills"]),
        "codex-acp" | "codex" => Some(&[".codex", "skills"]),
        "opencode" => Some(&[".config", "opencode", "skills"]),
        "gemini" => Some(&[".gemini", "skills"]),
        "goose" => Some(&[".config", "agents", "skills"]),
        "kiro" => Some(&[".kiro", "skills"]),
        "kimi" => Some(&[".kimi", "skills"]),
        "qwen" => Some(&[".qwen", "skills"]),
        "copilot" => Some(&[".copilot", "skills"]),
        _ => None,
    }
}

/// 轻量解析 `SKILL.md` 头部 YAML frontmatter 中的 `name` 与 `description`（仅读取前 4 KiB，零外部依赖）。
fn parse_skill_frontmatter(path: &Path) -> Option<(String, String)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 4096];
    let n = file.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let fallback_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("skill")
        .to_owned();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("---") {
        return Some((fallback_name, String::new()));
    }
    let mut name = None;
    let mut desc = None;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim().trim_matches('"').trim_matches('\'').trim();
            if val.is_empty() || val == "|" || val == ">" {
                continue;
            }
            match k.trim() {
                "name" if name.is_none() => name = Some(val.to_owned()),
                "description" if desc.is_none() => desc = Some(val.to_owned()),
                _ => {}
            }
        }
    }
    Some((name.unwrap_or(fallback_name), desc.unwrap_or_default()))
}

/// 扫描项目级与当前 Agent / 共享用户级目录下的 `*/SKILL.md`，返回按名称排序、去重后的选项列表。
fn discover_local_skills(cwd: &Path, agent_id: &str) -> Vec<PickerOption> {
    let mut dirs: Vec<(PathBuf, bool)> = vec![
        (cwd.join(".agents").join("skills"), true),
        (cwd.join(".dsh").join("skills"), true),
        (cwd.join(".claude").join("skills"), true),
        (cwd.join(".codex").join("skills"), true),
        (cwd.join(".opencode").join("skills"), true),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if let Some(parts) = user_skill_dir_for_agent(agent_id) {
            let mut p = home.clone();
            for seg in parts {
                p.push(seg);
            }
            dirs.push((p, false));
        }
        dirs.push((home.join(".agents").join("skills"), false));
    }

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (dir, is_project) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let skill_file = entry.path().join("SKILL.md");
            if !skill_file.is_file() {
                continue;
            }
            let Some((name, desc)) = parse_skill_frontmatter(&skill_file) else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let display_path = if is_project {
                skill_file
                    .strip_prefix(cwd)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| skill_file.to_string_lossy().into_owned())
            } else {
                crate::registry::shorten_home(&skill_file.to_string_lossy())
            };
            out.push(PickerOption {
                value: display_path,
                label: name,
                detail: desc,
                is_current: false,
            });
        }
    }
    out.sort_by_key(|a| a.label.to_ascii_lowercase());
    out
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
            let shown = sanitize_inline(display_override.unwrap_or(&model_label));
            ui.print_line(&format!("\x1b[32m✓ {kind_label} → {shown}\x1b[0m"));
        }
        Err(err) => ui.print_line(&format!("\x1b[31m✗ {}\x1b[0m", sanitize_inline(&err))),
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
        SlashOutcome::OpenPicker(ActivePicker::new_config(
            config_id, title, kind_label, options,
        ))
    }
}

fn echo_slash_cmd(ui: &Arc<TerminalUI>, trimmed: &str) {
    let safe = sanitize_inline(trimmed);
    ui.write_stdout(&format!("\r\x1b[J\x1b[1;36m❯\x1b[0m \x1b[2m{safe}\x1b[0m\n"));
}

/// 处理本地交互斜杠命令（`/new`、`/help`、`/?`、`/clear`、`/model`、`/thinking`、`/approve`、`/quit`、`/exit`）。
pub(super) fn handle_slash_command(
    text: &str,
    ui: &Arc<TerminalUI>,
    bridge: &Arc<AcpBridge>,
    ctx: &SessionContext,
    config_opts: &mut Vec<Json>,
) -> SlashOutcome {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return SlashOutcome::NotHandled;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).unwrap_or("");
    let session_id = ui.current_session_id();

    match cmd.to_ascii_lowercase().as_str() {
        "/quit" | "/exit" if arg.is_empty() => {
            ui.write_stdout("\r\x1b[J\n");
            SlashOutcome::Exit
        }
        "/new" if arg.is_empty() => {
            echo_slash_cmd(ui, trimmed);
            let cwd_str = ctx.cwd.to_string_lossy();
            ui.clear_remote_commands();
            match create_session(bridge, &cwd_str, ctx.tinc_mcp_bin.as_deref()) {
                Ok((new_sid, new_opts)) => {
                    ui.set_session_id(&new_sid);
                    // 自动审批只作用于原 ACP 会话，切换/重置会话时恢复逐次确认。
                    ui.set_skip_permissions(false);
                    *config_opts = new_opts;
                    let model_label = format_model_label(config_opts);
                    ui.set_status_model(&model_label);
                    ui.reset_usage();
                    ui.emit_title(&ctx.default_title);
                    ui.write_stdout("\x1b[2J\x1b[H");
                    ui.emit_session_header(&ctx.cwd, false);
                    ui.print_line(tr(
                        "\x1b[32m✓ 已开启新会话\x1b[0m",
                        "\x1b[32m✓ Started a new session\x1b[0m",
                    ));
                }
                Err(err) => {
                    ui.print_line(&format!("\x1b[31m✗ {}\x1b[0m", sanitize_inline(&err)));
                }
            }
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/skills" => {
            echo_slash_cmd(ui, trimmed);
            let skills = discover_local_skills(&ctx.cwd, &ctx.agent_id);
            if skills.is_empty() {
                ui.print_line(tr(
                    "\x1b[2m未在当前项目或用户目录找到任何 SKILL.md。\x1b[0m",
                    "\x1b[2mNo SKILL.md found in this project or user directory.\x1b[0m",
                ));
                ui.emit_prompt();
                return SlashOutcome::Handled;
            }
            if arg.is_empty() {
                return SlashOutcome::OpenPicker(ActivePicker::new_skills(skills));
            }
            let q = arg.to_ascii_lowercase();
            let found = skills
                .iter()
                .find(|s| s.label.eq_ignore_ascii_case(arg))
                .or_else(|| {
                    skills
                        .iter()
                        .find(|s| s.label.to_ascii_lowercase().starts_with(&q))
                });
            if let Some(opt) = found {
                ui.emit_prompt();
                return SlashOutcome::Prefill(format_skill_prefill(&opt.label, &opt.value));
            }
            ui.print_line(&tr_fmt!(
                "\x1b[31m✗ 未找到 Skill: {}\x1b[0m",
                "\x1b[31m✗ Skill not found: {}\x1b[0m";
                sanitize_inline(arg)
            ));
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/approve" => {
            echo_slash_cmd(ui, trimmed);
            let next = match arg.to_ascii_lowercase().as_str() {
                "" => Some(!ui.skip_permissions()),
                "on" | "true" | "1" | "yes" => Some(true),
                "off" | "false" | "0" | "no" => Some(false),
                _ => None,
            };
            match next {
                Some(enabled) => {
                    ui.set_skip_permissions(enabled);
                    if enabled {
                        ui.print_line(tr(
                            "\x1b[32m✓ 自动审批已开启（本会话免确认）\x1b[0m",
                            "\x1b[32m✓ Auto-approve enabled for this session\x1b[0m",
                        ));
                    } else {
                        ui.print_line(tr(
                            "\x1b[2m✓ 自动审批已关闭（工具调用恢复逐次确认）\x1b[0m",
                            "\x1b[2m✓ Auto-approve disabled (confirm each tool call)\x1b[0m",
                        ));
                    }
                }
                None => ui.print_line(tr(
                    "\x1b[31m✗ 用法: /approve [on|off]\x1b[0m",
                    "\x1b[31m✗ Usage: /approve [on|off]\x1b[0m",
                )),
            }
            ui.emit_prompt();
            SlashOutcome::Handled
        }
        "/help" | "/?" => {
            echo_slash_cmd(ui, trimmed);
            let mut help = String::from(tr(
                "\x1b[1;36m命令:\x1b[0m\n",
                "\x1b[1;36mCommands:\x1b[0m\n",
            ));
            for item in SLASH_COMMANDS {
                let _ = writeln!(help, "  {:<18} {}", item.cmd, item.desc());
            }
            let remote = ui.remote_commands();
            let extra_remote: Vec<_> = remote
                .iter()
                .filter(|rc| !is_builtin_slash_cmd(&format!("/{}", rc.name)))
                .collect();
            if !extra_remote.is_empty() {
                help.push_str(tr(
                    "\x1b[1;36mACP 命令:\x1b[0m\n",
                    "\x1b[1;36mACP Commands:\x1b[0m\n",
                ));
                for rc in extra_remote {
                    let full = format!("/{}", rc.name);
                    let label = format_remote_cmd_label(&full, rc.input_hint.as_deref());
                    let _ = writeln!(help, "  {label:<18} {}", rc.desc);
                }
            }
            help.push_str(tr(
                "\x1b[1;36m快捷键:\x1b[0m\n  \
                 !cmd 本地执行   @path Tab 路径补全   Shift/Opt+Enter 或行尾 \\ 换行\n  \
                 ←/→  Ctrl-A/E  Alt-←/→  ↑/↓ 历史/菜单  Ctrl-W/K/U  Ctrl-C 取消  权限 [y/a/n]",
                "\x1b[1;36mShortcuts:\x1b[0m\n  \
                 !cmd local shell   @path Tab path completion   Shift/Opt+Enter or trailing \\ newline\n  \
                 ←/→  Ctrl-A/E  Alt-←/→  ↑/↓ history/menu  Ctrl-W/K/U  Ctrl-C cancel  approve [y/a/n]",
            ));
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
                    tr("模型", "Model"),
                    tr("模型", "model"),
                    list_model_picker_options(config_opts),
                    tr(
                        "当前 ACP 会话未提供可切换的模型。",
                        "No selectable models advertised by ACP session.",
                    ),
                );
            }
            match resolve_model_value(config_opts, arg) {
                Ok(val) => apply_acp_config_option(
                    ui,
                    bridge,
                    &session_id,
                    "model",
                    tr("模型", "model"),
                    &val,
                    None,
                    config_opts,
                ),
                Err(err) => {
                    ui.print_line(&format!("\x1b[31m✗ {}\x1b[0m", sanitize_inline(&err)));
                }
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
                    tr("思考强度", "Thinking"),
                    tr("思考强度", "thinking"),
                    list_effort_picker_options(config_opts),
                    tr(
                        "当前模型未暴露思考强度（reasoning_effort）选项。",
                        "Active model does not expose reasoning_effort.",
                    ),
                );
            }
            match resolve_effort_value(config_opts, arg) {
                Ok(val) => apply_acp_config_option(
                    ui,
                    bridge,
                    &session_id,
                    "reasoning_effort",
                    tr("思考强度", "thinking"),
                    &val,
                    Some(&val),
                    config_opts,
                ),
                Err(err) => {
                    ui.print_line(&format!("\x1b[31m✗ {}\x1b[0m", sanitize_inline(&err)));
                }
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
        assert_eq!(filter_slash_commands("/", &[]).len(), SLASH_COMMANDS.len());
        let m = filter_slash_commands("/m", &[]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].insert, "/model ");
        let t = filter_slash_commands("/t", &[]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].insert, "/thinking ");
        assert!(filter_slash_commands("/model deepseek", &[]).is_empty());
        assert!(filter_slash_commands("hello", &[]).is_empty());

        let remote = vec![
            RemoteSlashCommand {
                name: "review".to_owned(),
                desc: "Code review".to_owned(),
                input_hint: Some("target".to_owned()),
            },
            RemoteSlashCommand {
                name: "plugins".to_owned(),
                desc: "Manage plugins".to_owned(),
                input_hint: None,
            },
            RemoteSlashCommand {
                name: "clear".to_owned(),
                desc: "Duplicate built-in".to_owned(),
                input_hint: None,
            },
        ];
        let all = filter_slash_commands("/", &remote);
        assert_eq!(all.len(), SLASH_COMMANDS.len() + 2);
        let rv = filter_slash_commands("/re", &remote);
        assert_eq!(rv.len(), 1);
        assert_eq!(rv[0].cmd, "/review <target>");
        assert_eq!(rv[0].insert, "/review ");
        let pl = filter_slash_commands("/pl", &remote);
        assert_eq!(pl.len(), 1);
        assert_eq!(pl[0].cmd, "/plugins");
        assert_eq!(pl[0].insert, "/plugins");
    }

    #[test]
    fn discover_local_skills_parses_frontmatter_and_deduplicates_project_first() {
        let dir = std::env::temp_dir().join(format!("acp-tty-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s1 = dir.join(".agents/skills/demo");
        std::fs::create_dir_all(&s1).expect("mkdir s1");
        std::fs::write(
            s1.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: \"Project demo skill\"\n---\n# Body\n",
        )
        .expect("write s1");

        let found = discover_local_skills(&dir, "dsh");
        let demo = found
            .iter()
            .find(|s| s.label == "demo-skill")
            .expect("should find project skill");
        assert_eq!(demo.detail, "Project demo skill");
        assert_eq!(demo.value, ".agents/skills/demo/SKILL.md");

        let _ = std::fs::remove_dir_all(&dir);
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
        let mut picker = ActivePicker::new_config("model", "Model", "model", options);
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
