//! AI Agent 交互式 TUI 与行内无交互（headless）命令构造、权限参数及会话续接策略。

use std::path::Path;

use super::{AgentKind, resolve_agent_binary_path};

/// 行内无交互 Agent 执行权限模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentPermissionMode {
    /// 默认安全（只读或各 CLI 默认无交互权限，不附加额外放权参数）。
    #[default]
    Safe,
    /// 允许修改工作区（附带各 CLI 的工作区读写放权参数）。
    WorkspaceWrite,
    /// 全部允许（附带各 CLI 的完全免确认/绕过沙箱参数，请谨慎使用）。
    AllowAll,
}

impl AgentPermissionMode {
    /// 序列化键值。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::WorkspaceWrite => "workspace_write",
            Self::AllowAll => "allow_all",
        }
    }

    /// 从字符串反序列化。
    pub fn parse(s: &str) -> Self {
        match s {
            "workspace_write" => Self::WorkspaceWrite,
            "allow_all" => Self::AllowAll,
            _ => Self::Safe,
        }
    }
}

impl AgentKind {
    /// 返回各 Agent 在指定权限模式下需追加的 CLI 放权参数（`Safe` 模式统一返回 `None`）。
    fn headless_permission_flag(self, permission: AgentPermissionMode) -> Option<&'static str> {
        match permission {
            AgentPermissionMode::Safe => None,
            AgentPermissionMode::WorkspaceWrite => match self {
                Self::Claude => Some(r#"--allowedTools "Read,Edit,Bash""#),
                Self::Codex => Some("--sandbox workspace-write"),
                Self::Copilot => Some("--allow-all-tools"),
                Self::Droid => Some("--auto medium"),
                _ => self.spec().shared_write_permission_flag,
            },
            AgentPermissionMode::AllowAll => match self {
                Self::Claude => Some("--dangerously-skip-permissions"),
                Self::Codex => Some("--dangerously-bypass-approvals-and-sandbox"),
                Self::Copilot => Some("--allow-all"),
                Self::Droid => Some("--skip-permissions-unsafe"),
                Self::DshTty => Some("--approve"),
                _ => self.spec().shared_write_permission_flag,
            },
        }
    }

    /// 返回当前 Agent 在无交互模式下是否支持续接上一轮对话（与 [`Self::headless_continue_flag`] 及子命令改写保持单一数据源）。
    pub const fn supports_headless_continue(self) -> bool {
        self.headless_continue_flag().is_some() || matches!(self, Self::Codex | Self::Amp)
    }

    /// 返回追加在子命令之后、权限参数之前的无交互续接参数（`Codex` / `Amp` 改写子命令本身，不走此项）。
    pub const fn headless_continue_flag(self) -> Option<&'static str> {
        self.spec().headless_continue_flag
    }

    /// 返回该 Agent 启动交互式 TUI / 终端会话所需的子命令参数（空切片表示直接运行主二进制）。
    pub const fn tui_launch_args(self) -> &'static [&'static str] {
        self.spec().tui_launch_args
    }
}

/// 检查用户自定义的 `extra_args` 是否已包含会话续接/隔离类参数（避免与自动续接参数冲突）。
pub fn extra_args_has_session_flag(extra_args: &str) -> bool {
    const CONFLICT_FLAGS: &[&str] = &[
        "--continue",
        "-c",
        "--resume",
        "-r",
        "--resume-id",
        "--session",
        "-s",
        "--session-id",
        "--conversation",
        "--fork",
        "--fork-session",
        "--worktree",
        "-w",
        "--no-session",
        "--restore-chat-history",
        "--connect",
        "--trust-folder",
    ];
    extra_args.split_whitespace().any(|tok| {
        let name = tok.split('=').next().unwrap_or(tok);
        CONFLICT_FLAGS.contains(&name)
    })
}

fn resolve_login_shell(user_shell: Option<&str>) -> String {
    let is_supported_shell = |s: &str| {
        let name = Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        matches!(name, "zsh" | "bash" | "fish")
    };
    user_shell
        .and_then(|s| s.split_whitespace().next())
        .filter(|s| is_supported_shell(s))
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("SHELL")
                .ok()
                .filter(|s| is_supported_shell(s))
        })
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".to_owned()
            } else {
                "/bin/sh".to_owned()
            }
        })
}

/// 构造用于新建终端标签并直接运行指定 Agent 交互式 TUI 的 `(shell, args)` 启动参数：
/// 通过用户登录交互式 Shell（`-lic`）先加载 `PATH` 与环境变量，再 `exec` 替换为目标 Agent 进程，
/// 既保证各类运行时/密钥环境完整，又让终端进程身份与退出行为直接归属该 Agent。
pub fn build_agent_tui_shell(
    kind: AgentKind,
    bin: &str,
    user_shell: Option<&str>,
) -> (String, Vec<String>) {
    let bin_token = if bin.trim().is_empty() {
        kind.default_binary_name().to_owned()
    } else {
        crate::paths::shell_quote_path(Path::new(bin.trim()))
    };
    let mut exec_cmd = format!("exec {bin_token}");
    for arg in kind.tui_launch_args() {
        exec_cmd.push(' ');
        exec_cmd.push_str(arg);
    }
    (
        resolve_login_shell(user_shell),
        vec!["-lic".to_owned(), exec_cmd],
    )
}

fn resolve_local_command_bin(kind: AgentKind) -> String {
    if kind == AgentKind::DshTty {
        super::resolve_acp_tty_binary()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| kind.default_binary_name().to_owned())
    } else {
        resolve_agent_binary_path(kind)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| kind.default_binary_name().to_owned())
    }
}

/// 按本机环境解析指定 Agent 的交互式 TUI 终端启动参数。
pub fn resolve_agent_tui_shell(
    kind: AgentKind,
    user_shell: Option<&str>,
) -> (String, Vec<String>) {
    let bin = resolve_local_command_bin(kind);
    build_agent_tui_shell(kind, &bin, user_shell)
}

/// 按本机环境解析用户自定义 CLI / ACP Agent 的交互式终端启动参数。
pub fn resolve_custom_agent_tui_shell(
    agent: &crate::app::settings::prefs::CustomAgentConfig,
    user_shell: Option<&str>,
) -> (String, Vec<String>) {
    let exec_cmd = if agent.acp {
        let acp_exe = super::resolve_acp_tty_binary();
        format!("exec {}", agent.acp_tty_prefix(acp_exe.as_deref(), false))
    } else {
        format!("exec {}", agent.command.trim())
    };
    (
        resolve_login_shell(user_shell),
        vec!["-lic".to_owned(), exec_cmd],
    )
}

/// 将用户附加 CLI 参数安全拼接到命令末尾（去除首尾空白并将换行压平为单个空格，保留引号内原有空格）。
fn append_extra_args(cmd: &mut String, extra_args: &str) {
    let extra = extra_args.trim();
    if extra.is_empty() {
        return;
    }
    cmd.push(' ');
    let mut prev_space = true;
    for ch in extra.chars() {
        if matches!(ch, '\r' | '\n') {
            if !prev_space {
                cmd.push(' ');
                prev_space = true;
            }
        } else {
            cmd.push(ch);
            prev_space = ch.is_whitespace();
        }
    }
    while cmd.ends_with(' ') {
        cmd.pop();
    }
}

/// 严格对齐 20 种 Agent 的官方无交互 CLI 参数约定，并统一将 `<prompt>`（含其前置选项）
/// 置于命令最末尾，避免部分 CLI 解析器在遇到位置参数后吞掉或拒绝后续权限参数与 `extra_args`：
/// - `prompt` 始终经 [`crate::paths::shell_quote_single`] 安全单引号转义；
/// - `bin` 经 [`crate::paths::shell_quote_path`] 安全处理；
/// - `permission` 控制权限模式：`Safe`（默认安全）、`WorkspaceWrite`（允许修改工作区）或 `AllowAll`（全部允许）；
/// - `continue_session` 为真且 `extra_args` 未自带会话类参数时，按 Agent 映射对应续接参数/子命令；
/// - `extra_args` 去除首尾空白并将换行替换为空格后置于 `<prompt>` 之前。
pub fn build_headless_command(
    kind: AgentKind,
    bin: &str,
    prompt: &str,
    permission: AgentPermissionMode,
    extra_args: &str,
    continue_session: bool,
) -> String {
    let bin_token = if bin.trim().is_empty() {
        kind.default_binary_name().to_owned()
    } else {
        crate::paths::shell_quote_path(Path::new(bin.trim()))
    };
    let quoted_prompt = crate::paths::shell_quote_single(prompt);
    let allow_write = permission != AgentPermissionMode::Safe;
    let should_continue = continue_session
        && kind.supports_headless_continue()
        && !extra_args_has_session_flag(extra_args);

    let (prefix_args, prompt_flag): (Option<&'static str>, Option<&'static str>) = match kind {
        AgentKind::Claude
        | AgentKind::Agy
        | AgentKind::Copilot
        | AgentKind::GrokBuild
        | AgentKind::Qwen
        | AgentKind::Kimi
        | AgentKind::Pi
        | AgentKind::Pig => (None, Some("-p")),
        AgentKind::Codex => (
            Some(if should_continue {
                "exec resume --last"
            } else {
                "exec"
            }),
            None,
        ),
        AgentKind::Droid => (Some("exec"), None),
        AgentKind::OpenCode => (Some("run"), None),
        AgentKind::Crush => (None, Some("run")),
        AgentKind::Aider => (Some("--yes"), Some("-m")),
        AgentKind::Goose => (Some("run"), Some("-t")),
        AgentKind::Amp => (
            if should_continue {
                Some("threads continue")
            } else {
                None
            },
            Some("-x"),
        ),
        AgentKind::Cline => (Some("-y"), None),
        AgentKind::Kiro => (Some("chat --no-interactive"), None),
        AgentKind::OpenHands => (Some("--headless"), Some("-t")),
        AgentKind::Dsh => (Some("--profile headless"), None),
        AgentKind::DshTty => (Some("--agent dsh --once --quiet"), None),
    };

    let mut cmd = if kind == AgentKind::Goose && allow_write {
        format!("GOOSE_MODE=auto {bin_token}")
    } else {
        bin_token
    };

    if let Some(prefix) = prefix_args {
        cmd.push(' ');
        cmd.push_str(prefix);
    }

    if should_continue
        && let Some(flag) = kind.headless_continue_flag()
    {
        cmd.push(' ');
        cmd.push_str(flag);
    }

    if let Some(flag) = kind.headless_permission_flag(permission) {
        cmd.push(' ');
        cmd.push_str(flag);
    }

    append_extra_args(&mut cmd, extra_args);

    if let Some(flag) = prompt_flag {
        cmd.push(' ');
        cmd.push_str(flag);
    }
    // 对以位置参数接收 prompt 的 CLI（含 `-p` 为布尔开关的 `agy`/`pi`/`pig` 与子命令 `crush run`），
    // 当 prompt 以 `-` 开头时补 `--` 分隔符，防止被目标 CLI 误解析为选项标志。
    let positional_prompt = prompt_flag.is_none()
        || matches!(
            kind,
            AgentKind::Crush | AgentKind::Agy | AgentKind::Pi | AgentKind::Pig
        );
    if positional_prompt && prompt.starts_with('-') {
        cmd.push_str(" --");
    }
    cmd.push(' ');
    cmd.push_str(&quoted_prompt);

    cmd
}

/// 按窗格位置（本地 / 远端 SSH·容器）与本机环境解析单次无交互（headless）Agent 命令：
/// 远端窗格不做本机 `PATH` 探测，统一使用默认命令名。
pub fn resolve_headless_command(
    kind: AgentKind,
    is_remote: bool,
    prompt: &str,
    permission: AgentPermissionMode,
    extra_args: &str,
    continue_session: bool,
) -> String {
    let bin = if is_remote {
        kind.default_binary_name().to_owned()
    } else {
        resolve_local_command_bin(kind)
    };
    build_headless_command(kind, &bin, prompt, permission, extra_args, continue_session)
}

/// 生成供设置页展示的无交互命令模板预览（零文件系统 I/O）。
pub fn headless_command_preview(
    kind: AgentKind,
    permission: AgentPermissionMode,
    extra_args: &str,
) -> String {
    build_headless_command(
        kind,
        kind.default_binary_name(),
        "<prompt>",
        permission,
        extra_args,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_headless_command_covers_all_20_agents_safe_and_write_modes() {
        let cases: &[(AgentKind, &str, &str)] = &[
            (
                AgentKind::Claude,
                "claude -p 'fix bug'",
                r#"claude --allowedTools "Read,Edit,Bash" -p 'fix bug'"#,
            ),
            (
                AgentKind::Codex,
                "codex exec 'fix bug'",
                "codex exec --sandbox workspace-write 'fix bug'",
            ),
            (
                AgentKind::Agy,
                "agy -p 'fix bug'",
                "agy --dangerously-skip-permissions -p 'fix bug'",
            ),
            (
                AgentKind::OpenCode,
                "opencode run 'fix bug'",
                "opencode run --auto 'fix bug'",
            ),
            (
                AgentKind::Copilot,
                "copilot -p 'fix bug'",
                "copilot --allow-all-tools -p 'fix bug'",
            ),
            (
                AgentKind::GrokBuild,
                "grok -p 'fix bug'",
                "grok --always-approve -p 'fix bug'",
            ),
            (AgentKind::Qwen, "qwen -p 'fix bug'", "qwen -p 'fix bug'"),
            (
                AgentKind::Kimi,
                "kimi -p 'fix bug'",
                "kimi --yolo -p 'fix bug'",
            ),
            (
                AgentKind::Aider,
                "aider --yes -m 'fix bug'",
                "aider --yes -m 'fix bug'",
            ),
            (
                AgentKind::Goose,
                "goose run -t 'fix bug'",
                "GOOSE_MODE=auto goose run -t 'fix bug'",
            ),
            (AgentKind::Amp, "amp -x 'fix bug'", "amp -x 'fix bug'"),
            (
                AgentKind::Crush,
                "crush run 'fix bug'",
                "crush run 'fix bug'",
            ),
            (
                AgentKind::Droid,
                "droid exec 'fix bug'",
                "droid exec --auto medium 'fix bug'",
            ),
            (AgentKind::Cline, "cline -y 'fix bug'", "cline -y 'fix bug'"),
            (
                AgentKind::Kiro,
                "kiro-cli chat --no-interactive 'fix bug'",
                "kiro-cli chat --no-interactive --trust-all-tools 'fix bug'",
            ),
            (
                AgentKind::OpenHands,
                "openhands --headless -t 'fix bug'",
                "openhands --headless -t 'fix bug'",
            ),
            (
                AgentKind::Dsh,
                "dsh --profile headless 'fix bug'",
                "dsh --profile headless --permission-mode workspace-write 'fix bug'",
            ),
            (AgentKind::Pi, "pi -p 'fix bug'", "pi -p 'fix bug'"),
            (AgentKind::Pig, "pig -p 'fix bug'", "pig -p 'fix bug'"),
            (
                AgentKind::DshTty,
                "acp-tty --agent dsh --once --quiet 'fix bug'",
                "acp-tty --agent dsh --once --quiet 'fix bug'",
            ),
        ];
        assert_eq!(cases.len(), AgentKind::ALL.len());
        for &(kind, expected_safe, expected_write) in cases {
            let bin = kind.default_binary_name();
            assert_eq!(
                build_headless_command(kind, bin, "fix bug", AgentPermissionMode::Safe, "", false),
                expected_safe,
                "safe mode mismatch for {kind:?}"
            );
            assert_eq!(
                build_headless_command(
                    kind,
                    bin,
                    "fix bug",
                    AgentPermissionMode::WorkspaceWrite,
                    "",
                    false,
                ),
                expected_write,
                "write mode mismatch for {kind:?}"
            );
        }
        assert_eq!(
            build_headless_command(
                AgentKind::OpenCode,
                "opencode",
                "--help 是什么",
                AgentPermissionMode::Safe,
                "",
                false,
            ),
            "opencode run -- '--help 是什么'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Pig,
                "pig",
                "-v",
                AgentPermissionMode::Safe,
                "",
                false,
            ),
            "pig -p -- '-v'"
        );
        // `-p <prompt>` 取值型 CLI 不在 `-p` 与 prompt 之间插 `--`，避免把 `--` 当成提示词。
        assert_eq!(
            build_headless_command(
                AgentKind::Claude,
                "claude",
                "-v",
                AgentPermissionMode::Safe,
                "",
                false,
            ),
            "claude -p '-v'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Claude,
                "claude",
                "fix bug",
                AgentPermissionMode::AllowAll,
                "",
                false,
            ),
            "claude --dangerously-skip-permissions -p 'fix bug'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Codex,
                "codex",
                "fix bug",
                AgentPermissionMode::AllowAll,
                "",
                false,
            ),
            "codex exec --dangerously-bypass-approvals-and-sandbox 'fix bug'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Copilot,
                "copilot",
                "fix bug",
                AgentPermissionMode::AllowAll,
                "",
                false,
            ),
            "copilot --allow-all -p 'fix bug'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Droid,
                "droid",
                "fix bug",
                AgentPermissionMode::AllowAll,
                "",
                false,
            ),
            "droid exec --skip-permissions-unsafe 'fix bug'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::DshTty,
                "acp-tty",
                "fix bug",
                AgentPermissionMode::AllowAll,
                "",
                false,
            ),
            "acp-tty --agent dsh --once --quiet --approve 'fix bug'"
        );
    }

    #[test]
    fn build_headless_command_continue_session_and_conflict_guard() {
        assert_eq!(
            build_headless_command(
                AgentKind::Claude,
                "claude",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "claude --continue -p 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::OpenCode,
                "opencode",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "opencode run --continue 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Codex,
                "codex",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "codex exec resume --last 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Kiro,
                "kiro-cli",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "kiro-cli chat --no-interactive --resume 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Goose,
                "goose",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "goose run -r -t 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::Amp,
                "amp",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "amp threads continue -x 'follow up'"
        );
        // 不支持续接的 Agent 静默跳过。
        assert_eq!(
            build_headless_command(
                AgentKind::Dsh,
                "dsh",
                "follow up",
                AgentPermissionMode::Safe,
                "",
                true,
            ),
            "dsh --profile headless 'follow up'"
        );
        // extra_args 已含会话/隔离参数时不再注入 --continue，避免冲突。
        assert_eq!(
            build_headless_command(
                AgentKind::Claude,
                "claude",
                "follow up",
                AgentPermissionMode::Safe,
                "--resume abc",
                true,
            ),
            "claude --resume abc -p 'follow up'"
        );
        assert_eq!(
            build_headless_command(
                AgentKind::OpenCode,
                "opencode",
                "follow up",
                AgentPermissionMode::Safe,
                "--session=s1",
                true,
            ),
            "opencode run --session=s1 'follow up'"
        );
    }

    #[test]
    fn build_agent_tui_shell_covers_bare_and_subcommand_agents() {
        let (sh, args) =
            build_agent_tui_shell(AgentKind::Claude, "/opt/bin/claude", Some("/bin/zsh"));
        assert_eq!(sh, "/bin/zsh");
        assert_eq!(args, vec!["-lic", "exec /opt/bin/claude"]);

        let (sh, args) =
            build_agent_tui_shell(AgentKind::Goose, "/opt/my bin/goose", Some("/bin/bash"));
        assert_eq!(sh, "/bin/bash");
        assert_eq!(args, vec!["-lic", "exec '/opt/my bin/goose' session"]);
        // 往返序列化/反序列化后，点击「重启」可无损恢复完整 Agent 启动参数
        let saved = crate::app::terminal::format_command_words(&sh, &args);
        assert_eq!(crate::app::terminal::command_words(&saved), Some((sh, args)));

        let (_, args) = build_agent_tui_shell(AgentKind::Dsh, "dsh", Some("/bin/zsh"));
        assert_eq!(args, vec!["-lic", "exec dsh tui"]);

        let (_, args) = build_agent_tui_shell(AgentKind::OpenCode, "", Some("/bin/zsh"));
        assert_eq!(args, vec!["-lic", "exec opencode"]);

        let (sh, args) = build_agent_tui_shell(
            AgentKind::DshTty,
            "/Applications/Tinc.app/Contents/MacOS/acp-tty",
            Some("/bin/zsh"),
        );
        assert_eq!(sh, "/bin/zsh");
        assert_eq!(
            args,
            vec![
                "-lic",
                "exec /Applications/Tinc.app/Contents/MacOS/acp-tty --agent dsh"
            ]
        );
    }

    #[test]
    fn build_headless_command_escapes_prompt_bin_and_extra_args() {
        let cmd = build_headless_command(
            AgentKind::Claude,
            "/opt/my bin/claude",
            "don't run $(rm -rf /) `ls`",
            AgentPermissionMode::WorkspaceWrite,
            "  --model sonnet\n--max-turns 5  ",
            false,
        );
        assert_eq!(
            cmd,
            r#"'/opt/my bin/claude' --allowedTools "Read,Edit,Bash" --model sonnet --max-turns 5 -p 'don'\''t run $(rm -rf /) `ls`'"#
        );
        assert_eq!(
            headless_command_preview(
                AgentKind::GrokBuild,
                AgentPermissionMode::AllowAll,
                "--model grok-3"
            ),
            "grok --always-approve --model grok-3 -p '<prompt>'"
        );
        assert_eq!(
            headless_command_preview(AgentKind::Crush, AgentPermissionMode::Safe, "--debug"),
            "crush --debug run '<prompt>'"
        );
    }
}
