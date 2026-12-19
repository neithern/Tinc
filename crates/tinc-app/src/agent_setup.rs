//! 多 AI Coding Agent（Claude Code / Codex / Antigravity / OpenCode）的
//! Hooks、Skill 与 MCP 配置探测、生成与一键安装逻辑。
//!
//! 供 `tinc hooks`、`tinc skill`、`tinc mcp` CLI 子命令与设置页「集成」面板共用。

use std::path::{Path, PathBuf};

use crate::i18n::{is_en, tr};
use crate::ipc::json_string;

/// 支持自动集成的 AI Coding Agent 类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    /// Anthropic Claude Code (`~/.claude/`).
    Claude,
    /// `OpenAI Codex CLI` (`~/.codex/`).
    Codex,
    /// `Antigravity` (`~/.gemini/`).
    Agy,
    /// `OpenCode` (`~/.config/opencode/`).
    OpenCode,
    /// GitHub Copilot CLI (`~/.copilot/`).
    Copilot,
    /// Grok Build CLI（原 Cursor CLI，`~/.grok/`）。
    GrokBuild,
    /// Qwen Code (`~/.qwen/`).
    Qwen,
    /// Kimi CLI (`~/.kimi/`).
    Kimi,
    /// Aider (`~/.aider/`).
    Aider,
    /// Goose (`~/.config/goose/`).
    Goose,
    /// Amp (`~/.config/amp/`).
    Amp,
    /// Crush (`~/.config/crush/`).
    Crush,
    /// Factory Droid (`~/.factory/`).
    Droid,
    /// Cline CLI (`~/.cline/`).
    Cline,
    /// Kiro CLI (`~/.kiro/`).
    Kiro,
    /// `OpenHands` (`~/.openhands/`).
    OpenHands,
    /// dsh (`~/.dsh/`).
    Dsh,
    /// Pi Coding Agent (`~/.pi/`).
    Pi,
    /// Pig (`~/.pig/`).
    Pig,
}

impl AgentKind {
    /// 全部支持的 Agent（按设置页展示顺序）。
    pub const ALL: [AgentKind; 19] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::Copilot,
        AgentKind::GrokBuild,
        AgentKind::Qwen,
        AgentKind::Kimi,
        AgentKind::Aider,
        AgentKind::Goose,
        AgentKind::Amp,
        AgentKind::Crush,
        AgentKind::Droid,
        AgentKind::Cline,
        AgentKind::Kiro,
        AgentKind::OpenHands,
        AgentKind::Dsh,
        AgentKind::Pi,
        AgentKind::Pig,
    ];

    /// 界面展示名称。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Agy => "Antigravity",
            Self::OpenCode => "OpenCode",
            Self::Copilot => "Copilot CLI",
            Self::GrokBuild => "Grok Build",
            Self::Qwen => "Qwen Code",
            Self::Kimi => "Kimi CLI",
            Self::Aider => "Aider",
            Self::Goose => "Goose",
            Self::Amp => "Amp",
            Self::Crush => "Crush",
            Self::Droid => "Factory Droid",
            Self::Cline => "Cline CLI",
            Self::Kiro => "Kiro CLI",
            Self::OpenHands => "OpenHands",
            Self::Dsh => "DeepSeek",
            Self::Pi => "Pi",
            Self::Pig => "Pig",
        }
    }

    /// 对应 CLI 参数短名（如 `--install-<cli_flag>`）。
    pub fn cli_flag(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::OpenCode => "opencode",
            Self::Copilot => "copilot",
            Self::GrokBuild => "grok",
            Self::Qwen => "qwen",
            Self::Kimi => "kimi",
            Self::Aider => "aider",
            Self::Goose => "goose",
            Self::Amp => "amp",
            Self::Crush => "crush",
            Self::Droid => "droid",
            Self::Cline => "cline",
            Self::Kiro => "kiro",
            Self::OpenHands => "openhands",
            Self::Dsh => "dsh",
            Self::Pi => "pi",
            Self::Pig => "pig",
        }
    }

    /// 按 CLI 参数短名解析 `AgentKind`。
    pub fn from_cli_flag(flag: &str) -> Option<Self> {
        match flag {
            "deepseek" => return Some(Self::Dsh),
            "antigravity" | "gemini" => return Some(Self::Agy),
            "grok-build" | "cursor" => return Some(Self::GrokBuild),
            _ => {}
        }
        Self::ALL.into_iter().find(|k| k.cli_flag() == flag)
    }

    /// 按进程名、OSC 7501 `app` 名称、展示名或常见别名解析 `AgentKind`（忽略大小写）。
    pub fn from_name(name: &str) -> Option<Self> {
        let s = name.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(kind) = Self::ALL.into_iter().find(|k| {
            k.cli_flag().eq_ignore_ascii_case(s)
                || k.display_name().eq_ignore_ascii_case(s)
                || k.binary_names().iter().any(|b| b.eq_ignore_ascii_case(s))
        }) {
            return Some(kind);
        }
        match s.to_ascii_lowercase().as_str() {
            "claude-code" => Some(Self::Claude),
            "codex-cli" => Some(Self::Codex),
            "antigravity" | "gemini" | "gemini-cli" => Some(Self::Agy),
            "open-code" => Some(Self::OpenCode),
            "copilot-cli" => Some(Self::Copilot),
            "grok-build" | "grok-cli" | "cursor" | "cursor-cli" => Some(Self::GrokBuild),
            "qwen-code" => Some(Self::Qwen),
            "kimi-cli" => Some(Self::Kimi),
            "factory" | "factory-droid" => Some(Self::Droid),
            "cline-cli" => Some(Self::Cline),
            "open-hands" => Some(Self::OpenHands),
            "deepseek" => Some(Self::Dsh),
            _ => None,
        }
    }

    /// 是否支持 Hooks / Notify 状态桥接。
    pub fn supports_hooks(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Agy)
    }

    /// 对应 CLI 可执行文件候选名称。
    pub fn binary_names(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude"],
            Self::Codex => &["codex"],
            Self::Agy => &["agy", "gemini"],
            Self::OpenCode => &["opencode"],
            Self::Copilot => &["copilot"],
            Self::GrokBuild => &["grok", "cursor-agent"],
            Self::Qwen => &["qwen"],
            Self::Kimi => &["kimi"],
            Self::Aider => &["aider"],
            Self::Goose => &["goose"],
            Self::Amp => &["amp"],
            Self::Crush => &["crush"],
            Self::Droid => &["droid"],
            Self::Cline => &["cline"],
            Self::Kiro => &["kiro-cli"],
            Self::OpenHands => &["openhands"],
            Self::Dsh => &["dsh"],
            Self::Pi => &["pi"],
            Self::Pig => &["pig"],
        }
    }

    /// 首选默认可执行文件名（零 I/O，供命令预览与兜底使用）。
    pub fn default_binary_name(self) -> &'static str {
        self.binary_names().first().copied().unwrap_or(self.cli_flag())
    }

    /// 在 [`AgentKind::ALL`] 中的稳定位掩码（用于 `TincApp` 零堆分配紧凑缓存）。
    pub(crate) const fn bit(self) -> u32 {
        1u32 << (self as u32)
    }
}

/// 单个 Agent 在当前用户主目录中的集成状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentStatus {
    /// Skill 文档是否已写入。
    pub skill_installed: bool,
    /// Hooks / Notify 桥接是否已配置。
    pub hooks_installed: bool,
    /// 该 Agent 是否支持 Hooks / Notify。
    pub supports_hooks: bool,
}

impl AgentStatus {
    /// 是否已完成该 Agent 支持的全部集成项。
    pub fn is_complete(self) -> bool {
        if self.supports_hooks {
            self.skill_installed && self.hooks_installed
        } else {
            self.skill_installed
        }
    }

    /// 返回面向设置页展示的简短中文状态文案。
    pub fn summary(self) -> &'static str {
        match (self.supports_hooks, self.hooks_installed, self.skill_installed) {
            (true, true, true) => tr("已配置 Hooks & Skill", "Hooks & Skill configured"),
            (true, true, false) => tr("已配置 Hooks，未装 Skill", "Hooks configured, Skill missing"),
            (true, false, true) => tr("已安装 Skill，未配 Hooks", "Skill installed, Hooks missing"),
            (false, _, true) => tr("已安装 Skill", "Skill installed"),
            _ => tr("未配置", "Not configured"),
        }
    }
}

fn home_dir() -> Result<PathBuf, String> {
    crate::paths::cached_home()
        .map(PathBuf::from)
        .ok_or_else(|| tr("未找到 HOME 环境变量", "HOME environment variable not set").to_owned())
}

/// 构造可执行文件搜索目录列表：合并当前 `PATH` 与 macOS GUI 进程默认缺失的常用安装目录。
fn search_path_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            push_unique(dir);
        }
    }
    push_unique(PathBuf::from("/opt/homebrew/bin"));
    push_unique(PathBuf::from("/usr/local/bin"));
    if let Some(home) = home {
        push_unique(home.join(".local").join("bin"));
        push_unique(home.join(".npm-global").join("bin"));
        push_unique(home.join(".volta").join("bin"));
        push_unique(home.join(".bun").join("bin"));
        push_unique(home.join(".cargo").join("bin"));
    }
    dirs
}

/// 检测指定 Agent 是否已安装在本机：只检查搜索目录中是否存在候选可执行文件。
///
/// 不以配置目录（如 `~/.claude`）作为安装依据，避免软件卸载残留导致误判。
pub fn is_agent_installed(kind: AgentKind) -> bool {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    resolve_agent_binary_in_dirs(kind, &dirs).is_some()
}

/// 按候选顺序在指定目录列表中查找指定 Agent 真实存在的可执行文件名。
pub(crate) fn resolve_agent_binary_in_dirs(kind: AgentKind, dirs: &[PathBuf]) -> Option<String> {
    for &bin in kind.binary_names() {
        if crate::paths::find_in_dirs(bin, dirs.iter().map(PathBuf::as_path)).is_some() {
            return Some(bin.to_owned());
        }
    }
    None
}

/// 优先按顺序在 `$PATH` 与常见安装目录查找指定 Agent 真实存在的可执行文件名
/// （如 `agy` 优先于 `gemini`、`grok` 优先于 `cursor-agent`）；未命中时返回 `None`。
pub fn resolve_agent_binary(kind: AgentKind) -> Option<String> {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    resolve_agent_binary_in_dirs(kind, &dirs)
}

/// 将已安装 Agent 列表编码为紧凑位掩码。
pub(crate) fn installed_agents_mask(agents: &[(AgentKind, AgentStatus)]) -> u32 {
    agents.iter().fold(0u32, |mask, (kind, _)| mask | kind.bit())
}

/// 按 [`AgentKind::ALL`] 顺序返回位掩码中首个已安装的 Agent。
pub(crate) fn first_agent_in_mask(mask: u32) -> Option<AgentKind> {
    AgentKind::ALL.into_iter().find(|kind| (mask & kind.bit()) != 0)
}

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
                _ => self.shared_write_permission_flag(),
            },
            AgentPermissionMode::AllowAll => match self {
                Self::Claude => Some("--dangerously-skip-permissions"),
                Self::Codex => Some("--dangerously-bypass-approvals-and-sandbox"),
                Self::Copilot => Some("--allow-all"),
                Self::Droid => Some("--skip-permissions-unsafe"),
                _ => self.shared_write_permission_flag(),
            },
        }
    }

    /// `WorkspaceWrite` 与 `AllowAll` 共享同一放权参数的 Agent 映射。
    fn shared_write_permission_flag(self) -> Option<&'static str> {
        match self {
            Self::Agy => Some("--dangerously-skip-permissions"),
            Self::GrokBuild => Some("--always-approve"),
            Self::Kimi => Some("--yolo"),
            Self::Kiro => Some("--trust-all-tools"),
            Self::Dsh => Some("--permission-mode workspace-write"),
            _ => None,
        }
    }
}

/// 构造单次无交互（headless）Agent 执行命令。
///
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

impl AgentKind {
    /// 返回当前 Agent 在无交互模式下是否支持续接上一轮对话（与 [`Self::headless_continue_flag`] 及子命令改写保持单一数据源）。
    pub const fn supports_headless_continue(self) -> bool {
        self.headless_continue_flag().is_some() || matches!(self, Self::Codex | Self::Amp)
    }

    /// 返回追加在子命令之后、权限参数之前的无交互续接参数（`Codex` / `Amp` 改写子命令本身，不走此项）。
    pub const fn headless_continue_flag(self) -> Option<&'static str> {
        match self {
            Self::Claude
            | Self::Agy
            | Self::OpenCode
            | Self::Copilot
            | Self::GrokBuild
            | Self::Qwen
            | Self::Kimi
            | Self::Pi
            | Self::Pig => Some("--continue"),
            Self::Kiro => Some("--resume"),
            Self::Aider => Some("--restore-chat-history"),
            Self::Goose => Some("-r"),
            Self::Codex
            | Self::Amp
            | Self::Crush
            | Self::Droid
            | Self::Cline
            | Self::OpenHands
            | Self::Dsh => None,
        }
    }

    /// 返回该 Agent 启动交互式 TUI / 终端会话所需的子命令参数（空切片表示直接运行主二进制）。
    pub const fn tui_launch_args(self) -> &'static [&'static str] {
        match self {
            Self::Goose => &["session"],
            Self::Dsh => &["tui"],
            Self::Claude
            | Self::Codex
            | Self::Agy
            | Self::OpenCode
            | Self::Copilot
            | Self::GrokBuild
            | Self::Qwen
            | Self::Kimi
            | Self::Aider
            | Self::Amp
            | Self::Crush
            | Self::Droid
            | Self::Cline
            | Self::Kiro
            | Self::OpenHands
            | Self::Pi
            | Self::Pig => &[],
        }
    }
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
    let is_supported_shell = |s: &str| {
        let name = Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        matches!(name, "zsh" | "bash" | "fish")
    };
    let shell_prog = user_shell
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
        });
    (shell_prog, vec!["-lic".to_owned(), exec_cmd])
}

/// 严格对齐 19 种 Agent 的官方无交互 CLI 参数约定，并统一将 `<prompt>`（含其前置选项）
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

    let extra = extra_args.trim();
    if !extra.is_empty() {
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

    if let Some(flag) = prompt_flag {
        cmd.push(' ');
        cmd.push_str(flag);
    }
    cmd.push(' ');
    cmd.push_str(&quoted_prompt);

    cmd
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

fn hooks_dir(home: &Path) -> PathBuf {
    home.join(".config").join("tinc").join("hooks")
}

/// 返回指定 Agent 对应的 `SKILL.md` 安装路径。
pub fn skill_path(home: &Path, kind: AgentKind) -> PathBuf {
    match kind {
        AgentKind::Claude => home.join(".claude").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Codex => home.join(".codex").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Agy => home.join(".gemini").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::OpenCode => home
            .join(".config")
            .join("opencode")
            .join("skills")
            .join("tinc")
            .join("SKILL.md"),
        AgentKind::Copilot => home.join(".copilot").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::GrokBuild => home.join(".grok").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Qwen => home.join(".qwen").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Kimi => home.join(".kimi").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Aider | AgentKind::Amp => {
            home.join(".agents").join("skills").join("tinc").join("SKILL.md")
        }
        AgentKind::Goose => home
            .join(".config")
            .join("agents")
            .join("skills")
            .join("tinc")
            .join("SKILL.md"),
        AgentKind::Crush => home.join(".crush").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Droid => home.join(".factory").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Cline => home.join(".cline").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Kiro => home.join(".kiro").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::OpenHands => home
            .join(".openhands")
            .join("skills")
            .join("tinc")
            .join("SKILL.md"),
        AgentKind::Dsh => home.join(".dsh").join("skills").join("tinc").join("SKILL.md"),
        AgentKind::Pi => home
            .join(".pi")
            .join("agent")
            .join("skills")
            .join("tinc")
            .join("SKILL.md"),
        AgentKind::Pig => home
            .join(".pig")
            .join("agent")
            .join("skills")
            .join("tinc")
            .join("SKILL.md"),
    }
}

/// 返回指定 Agent 的 OSC 7501 桥接脚本路径与宿主配置文件路径。
fn hook_paths(home: &Path, kind: AgentKind) -> Option<(PathBuf, PathBuf, &'static str)> {
    let dir = hooks_dir(home);
    match kind {
        AgentKind::Claude => Some((
            dir.join("claude-osc7501.sh"),
            home.join(".claude").join("settings.json"),
            "claude-osc7501.sh",
        )),
        AgentKind::Codex => Some((
            dir.join("codex-osc7501.sh"),
            home.join(".codex").join("config.toml"),
            "codex-osc7501.sh",
        )),
        AgentKind::Agy => Some((
            dir.join("agy-osc7501.sh"),
            home.join(".gemini").join("settings.json"),
            "agy-osc7501.sh",
        )),
        _ => None,
    }
}

/// 探测单个 Agent 的集成状态。
pub fn detect_status(kind: AgentKind) -> AgentStatus {
    let supports_hooks = kind.supports_hooks();
    let Ok(home) = home_dir() else {
        return AgentStatus {
            skill_installed: false,
            hooks_installed: false,
            supports_hooks,
        };
    };
    let skill_installed = skill_path(&home, kind).is_file();
    let hooks_installed = hook_paths(&home, kind).is_some_and(|(script, config, marker)| {
        script.is_file()
            && std::fs::read_to_string(&config)
                .map(|s| s.contains(marker))
                .unwrap_or(false)
    });
    AgentStatus {
        skill_installed,
        hooks_installed,
        supports_hooks,
    }
}

/// 探测全部支持 Agent 的集成状态。
pub fn detect_all() -> Vec<(AgentKind, AgentStatus)> {
    AgentKind::ALL
        .into_iter()
        .map(|kind| (kind, detect_status(kind)))
        .collect()
}

/// 仅探测并返回本机已安装的 AI Agent 及其集成状态。
pub fn detect_installed_agents() -> Vec<(AgentKind, AgentStatus)> {
    AgentKind::ALL
        .into_iter()
        .filter(|&kind| is_agent_installed(kind))
        .map(|kind| (kind, detect_status(kind)))
        .collect()
}

/// 安装或更新指定 Agent 的 `SKILL.md`。
///
/// # Errors
///
/// 当 `$HOME` 缺失、目录创建失败或文件写入失败时返回错误描述。
pub fn install_skill(kind: AgentKind) -> Result<String, String> {
    let home = home_dir()?;
    let target = skill_path(&home, kind);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| crate::i18n::tr_fmt!("创建目录失败：{e}", "建立目錄失敗：{e}", "Failed to create directory: {e}"))?;
    }
    crate::paths::write_atomic(&target, SKILL_MD, false).map_err(|e| crate::i18n::tr_fmt!("写入 Skill 失败：{e}", "寫入 Skill 失敗：{e}", "Failed to write Skill: {e}"))?;
    Ok(crate::i18n::tr_fmt!("已安装 {} Skill：{}", "已安裝 {} Skill：{}", "Installed {} Skill: {}"; kind.display_name(), target.display()))
}

/// 生成指定 Agent 的 Hooks / Notify 配置片段（不修改文件）。
///
/// # Errors
///
/// 当 `$HOME` 缺失或该 Agent 不使用 Hooks 桥接脚本时返回错误描述。
pub fn hooks_snippet(kind: AgentKind) -> Result<(PathBuf, String), String> {
    let home = home_dir()?;
    let Some((script_path, _, _)) = hook_paths(&home, kind) else {
        return Err(crate::i18n::tr_fmt!("{} 暂无需 Hooks 桥接脚本，请直接安装 Skill", "{} 暫不需要 Hooks 橋接指令碼，請直接安裝 Skill", "{} does not need a Hooks bridge script; install Skill directly"; kind.display_name()));
    };
    let script_str = script_path.to_string_lossy();
    let snippet = match kind {
        AgentKind::Claude => claude_hooks_json(&script_str),
        AgentKind::Codex => codex_notify_toml(&script_str),
        AgentKind::Agy => agy_hooks_json(&script_str),
        _ => String::new(),
    };
    Ok((script_path, snippet))
}

/// 安装指定 Agent 的 OSC 7501 Hooks / Notify 桥接脚本并安全合并配置。
///
/// # Errors
///
/// 当 `$HOME` 缺失、脚本写入失败或配置文件写入失败时返回错误描述。
pub fn install_hooks(kind: AgentKind) -> Result<String, String> {
    let home = home_dir()?;
    let Some((script_path, config_path, marker)) = hook_paths(&home, kind) else {
        return Err(crate::i18n::tr_fmt!("{} 暂无需 Hooks 桥接脚本", "{} 暫不需要 Hooks 橋接指令碼", "{} does not need a Hooks bridge script"; kind.display_name()));
    };
    if let Some(parent) = script_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| crate::i18n::tr_fmt!("创建目录失败：{e}", "建立目錄失敗：{e}", "Failed to create directory: {e}"))?;
    }
    let Some(script_body) = local_hook_script(kind) else {
        return Err(tr("不支持的 Agent", "Unsupported Agent").to_owned());
    };
    crate::paths::write_atomic(&script_path, &script_body, false).map_err(|e| crate::i18n::tr_fmt!("写入桥接脚本失败：{e}", "寫入橋接指令碼失敗：{e}", "Failed to write bridge script: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755));
    }

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| crate::i18n::tr_fmt!("创建配置目录失败：{e}", "建立設定目錄失敗：{e}", "Failed to create config directory: {e}"))?;
    }

    let script_str = script_path.to_string_lossy().into_owned();
    match kind {
        AgentKind::Claude => {
            let snippet = claude_hooks_json(&script_str);
            merge_json_hooks(&config_path, &script_path, marker, &snippet)
        }
        AgentKind::Agy => {
            let snippet = agy_hooks_json(&script_str);
            merge_json_hooks(&config_path, &script_path, marker, &snippet)
        }
        AgentKind::Codex => {
            let snippet = codex_notify_toml(&script_str);
            merge_codex_toml(&config_path, &script_path, marker, &snippet)
        }
        _ => Ok(String::new()),
    }
}

/// 一键为指定 Agent 安装 Skill 与（若支持）Hooks 桥接。
///
/// # Errors
///
/// 当 Skill 或 Hooks 安装失败时返回错误描述。
pub fn install_all_for(kind: AgentKind) -> Result<String, String> {
    let skill_msg = install_skill(kind)?;
    if kind.supports_hooks() {
        let hooks_msg = install_hooks(kind)?;
        Ok(format!("{skill_msg}\n{hooks_msg}"))
    } else {
        Ok(skill_msg)
    }
}

fn merge_json_hooks(
    settings_path: &Path,
    script_path: &Path,
    marker: &str,
    snippet: &str,
) -> Result<String, String> {
    match std::fs::read_to_string(settings_path) {
        Ok(existing) => {
            if existing.contains(marker) {
                return Ok(crate::i18n::tr_fmt!("已更新桥接脚本：{}（{} 中已存在 Tinc Hooks 配置）", "已更新橋接指令碼：{}（{} 中已存在 Tinc Hooks 設定）", "Updated bridge script: {} (Tinc Hooks already present in {})"; script_path.display(),
                        settings_path.display()));
            }
            if let Some(winc_config::Json::Object(obj)) = winc_config::Json::parse(&existing) {
                if obj.iter().any(|(k, _)| k == "hooks") {
                    return Ok(crate::i18n::tr_fmt!("已写入桥接脚本：{}。检测到 {} 已有自定义 hooks 字段，为避免覆盖请手动合并：\n\n{snippet}", "已寫入橋接指令碼：{}。偵測到 {} 已有自訂 hooks 欄位，為避免覆寫請手動合併：\n\n{snippet}", "Wrote bridge script: {}. Custom hooks detected in {}; please merge manually to avoid overwriting:\n\n{snippet}"; script_path.display(),
                            settings_path.display()));
                }
                let trimmed = existing.trim_end();
                if let Some(prefix) = trimmed.strip_suffix('}') {
                    let prefix_trim = prefix.trim_end();
                    let sep = if prefix_trim.ends_with('{') { "\n" } else { ",\n" };
                    let hooks_inner = snippet
                        .trim()
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .unwrap_or("");
                    let merged = format!("{prefix_trim}{sep}{hooks_inner}}}\n");
                    crate::paths::write_atomic(settings_path, &merged, false).map_err(|e| {
                        crate::i18n::tr_fmt!("写入 {} 失败：{e}", "寫入 {} 失敗：{e}", "Failed to write {}: {e}"; settings_path.display())
                    })?;
                    return Ok(crate::i18n::tr_fmt!("已安装桥接脚本 {} 并更新 {}", "已安裝橋接指令碼 {} 並更新 {}", "Installed bridge script {} and updated {}"; script_path.display(),
                            settings_path.display()));
                }
            }
            Ok(crate::i18n::tr_fmt!("已写入桥接脚本：{}。请将以下配置手动加入 {}：\n\n{snippet}", "已寫入橋接指令碼：{}。請將以下設定手動加入 {}：\n\n{snippet}", "Wrote bridge script: {}. Please add the following config to {} manually:\n\n{snippet}"; script_path.display(),
                    settings_path.display()))
        }
        Err(_) => {
            crate::paths::write_atomic(settings_path, &format!("{snippet}\n"), false).map_err(|e| {
                crate::i18n::tr_fmt!("创建 {} 失败：{e}", "建立 {} 失敗：{e}", "Failed to create {}: {e}"; settings_path.display())
            })?;
            Ok(crate::i18n::tr_fmt!("已安装桥接脚本 {} 并创建 {}", "已安裝橋接指令碼 {} 並建立 {}", "Installed bridge script {} and created {}"; script_path.display(),
                    settings_path.display()))
        }
    }
}

fn merge_codex_toml(
    config_path: &Path,
    script_path: &Path,
    marker: &str,
    snippet: &str,
) -> Result<String, String> {
    match std::fs::read_to_string(config_path) {
        Ok(existing) => {
            if existing.contains(marker) {
                return Ok(crate::i18n::tr_fmt!("已更新桥接脚本：{}（{} 中已存在 Tinc notify 配置）", "已更新橋接指令碼：{}（{} 中已存在 Tinc notify 設定）", "Updated bridge script: {} (Tinc notify already present in {})"; script_path.display(),
                        config_path.display()));
            }
            let has_notify = existing.lines().any(|line| {
                let t = line.trim_start();
                !t.starts_with('#') && (t.starts_with("notify ") || t.starts_with("notify="))
            });
            if has_notify {
                return Ok(crate::i18n::tr_fmt!("已写入桥接脚本：{}。检测到 {} 已有 notify 配置，为避免覆盖请手动合并：\n\n{snippet}", "已寫入橋接指令碼：{}。偵測到 {} 已有 notify 設定，為避免覆寫請手動合併：\n\n{snippet}", "Wrote bridge script: {}. Existing notify config detected in {}; please merge manually:\n\n{snippet}"; script_path.display(),
                        config_path.display()));
            }
            // TOML 顶层键需放在首个 `[section]` 之前，否则会落入最后一个 section。
            let merged = if let Some(sec_pos) = existing.find("\n[") {
                let (head, tail) = existing.split_at(sec_pos);
                format!("{head}\n{snippet}\n{tail}")
            } else if existing.trim_start().starts_with('[') {
                format!("{snippet}\n\n{existing}")
            } else {
                let sep = if existing.is_empty() || existing.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                format!("{existing}{sep}{snippet}\n")
            };
            crate::paths::write_atomic(config_path, &merged, false).map_err(|e| {
                crate::i18n::tr_fmt!("写入 {} 失败：{e}", "寫入 {} 失敗：{e}", "Failed to write {}: {e}"; config_path.display())
            })?;
            Ok(crate::i18n::tr_fmt!("已安装桥接脚本 {} 并更新 {}", "已安裝橋接指令碼 {} 並更新 {}", "Installed bridge script {} and updated {}"; script_path.display(),
                    config_path.display()))
        }
        Err(_) => {
            crate::paths::write_atomic(config_path, &format!("{snippet}\n"), false).map_err(|e| {
                crate::i18n::tr_fmt!("创建 {} 失败：{e}", "建立 {} 失敗：{e}", "Failed to create {}: {e}"; config_path.display())
            })?;
            Ok(crate::i18n::tr_fmt!("已安装桥接脚本 {} 并创建 {}", "已安裝橋接指令碼 {} 並建立 {}", "Installed bridge script {} and created {}"; script_path.display(),
                    config_path.display()))
        }
    }
}

/// 返回复制到剪贴板的标准 MCP JSON 配置片段（适用于 Claude Code / Antigravity / Grok Build）。
pub fn mcp_json_snippet() -> &'static str {
    r#"{
  "mcpServers": {
    "tinc": {
      "command": "tinc",
      "args": ["mcp"]
    }
  }
}"#
}

/// 返回涵盖 Claude Code、Antigravity、Codex 的完整 MCP 接入说明。
pub fn mcp_full_config_doc() -> String {
    if is_en() {
        format!(
            "\
# Tinc Built-in MCP Server (stdio JSON-RPC 2.0)
# Prerequisite: install `tinc` to PATH via Settings -> Integrations -> Install tinc command (or use its absolute path)

## 1. Claude Code (one-line CLI setup)
claude mcp add tinc -- tinc mcp

## 2. Claude Code / Antigravity / Grok Build (JSON config)
{}

## 3. Codex CLI (~/.codex/config.toml)
[mcp_servers.tinc]
command = \"tinc\"
args = [\"mcp\"]",
            mcp_json_snippet()
        )
    } else {
        format!(
            "\
# Tinc 内置 MCP Server（stdio JSON-RPC 2.0）
# 前提：已通过「设置 → 集成 → 安装 tinc 命令」将 tinc 安装到 PATH（或使用绝对路径）

## 1. Claude Code（命令行一键添加）
claude mcp add tinc -- tinc mcp

## 2. Claude Code / Antigravity / Grok Build（JSON 配置）
{}

## 3. Codex CLI（~/.codex/config.toml）
[mcp_servers.tinc]
command = \"tinc\"
args = [\"mcp\"]",
            mcp_json_snippet()
        )
    }
}

fn claude_hooks_json(script: &str) -> String {
    let quoted = crate::paths::shell_quote_single(script);
    let q = |arg: &str| json_string(&format!("{quoted} {arg}"));
    format!(
        r#"{{
  "hooks": {{
    "UserPromptSubmit": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "PreToolUse": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "Notification": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "PermissionRequest": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "Stop": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ]
  }}
}}"#,
        q("working"),
        q("working"),
        q("blocked"),
        q("blocked"),
        q("done")
    )
}

fn agy_hooks_json(script: &str) -> String {
    let quoted = crate::paths::shell_quote_single(script);
    let q = |arg: &str| json_string(&format!("{quoted} {arg}"));
    format!(
        r#"{{
  "hooks": {{
    "BeforeAgent": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "BeforeTool": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "Notification": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ],
    "AfterAgent": [
      {{
        "hooks": [{{ "type": "command", "command": {} }}]
      }}
    ]
  }}
}}"#,
        q("working"),
        q("working"),
        q("blocked"),
        q("done")
    )
}

fn codex_notify_toml(script: &str) -> String {
    format!("notify = [{}]", json_string(script))
}

const SH_EMIT_OSC7501: &str = r#"emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}"#;

const SH_EXTRACT_MSG_B64_STDIN: &str = r#"extract_msg_b64() {
  [ ! -t 0 ] || return 0
  command -v python3 >/dev/null 2>&1 || return 0
  python3 -c '
import base64, json, os, sys
try:
    d = json.loads(sys.stdin.read())
except Exception:
    raise SystemExit(0)
if not isinstance(d, dict):
    raise SystemExit(0)
msg = ""
tool = d.get("tool_name")
if isinstance(tool, str) and tool.strip():
    inp = d.get("tool_input") if isinstance(d.get("tool_input"), dict) else {}
    arg = ""
    for k in ("command", "file_path", "path", "pattern", "query", "description"):
        v = inp.get(k)
        if isinstance(v, str) and v.strip():
            arg = os.path.basename(v.strip()) if k in ("file_path", "path") else v.strip()
            break
    msg = f"{tool.strip()}: {arg}" if arg else tool.strip()
if not msg:
    for k in ("last_assistant_message", "message", "prompt", "title"):
        v = d.get(k)
        if isinstance(v, str) and v.strip():
            msg = v.strip()
            break
msg = " ".join(msg.split())
if msg:
    msg = msg[:80]
    print(":msg=" + base64.b64encode(msg.encode("utf-8")).decode("ascii"), end="")
' 2>/dev/null
}"#;

const SH_EXTRACT_MSG_B64_CODEX: &str = r#"extract_msg_b64() {
  [ -n "${1:-}" ] || return 0
  command -v python3 >/dev/null 2>&1 || return 0
  RAW_PAYLOAD="$1" python3 -c '
import base64, json, os
try:
    d = json.loads(os.environ.get("RAW_PAYLOAD", ""))
except Exception:
    raise SystemExit(0)
if not isinstance(d, dict):
    raise SystemExit(0)
msg = ""
for k in ("last-assistant-message", "last_assistant_message", "message", "title"):
    v = d.get(k)
    if isinstance(v, str) and v.strip():
        msg = v.strip()
        break
if not msg and isinstance(d.get("input-messages"), list):
    for item in reversed(d["input-messages"]):
        if isinstance(item, str) and item.strip():
            msg = item.strip()
            break
msg = " ".join(msg.split())
if msg:
    msg = msg[:80]
    print(":msg=" + base64.b64encode(msg.encode("utf-8")).decode("ascii"), end="")
' 2>/dev/null
}"#;

fn hook_env_guard(remote: bool) -> &'static str {
    if remote {
        r#"[ "${TINC_OSC7501:-1}" = "0" ] && exit 0"#
    } else {
        r#"[ "${TERM_PROGRAM:-}" = "tinc" ] || exit 0"#
    }
}

fn build_stdin_hook_script(app: &str, comment: &str, remote: bool) -> String {
    let guard = hook_env_guard(remote);
    format!(
        "#!/bin/sh\n# {comment}\n{guard}\n[ -w /dev/tty ] || exit 0\n\n{SH_EMIT_OSC7501}\n\n{SH_EXTRACT_MSG_B64_STDIN}\n\ncase \"${{1:-}}\" in\n  working)\n    msg_part=$(extract_msg_b64)\n    emit_osc7501 \"state=working:app={app}${{msg_part}}\"\n    ;;\n  blocked)\n    msg_part=$(extract_msg_b64)\n    emit_osc7501 \"state=blocked:kind=permission:app={app}${{msg_part}}\"\n    ;;\n  done)\n    msg_part=$(extract_msg_b64)\n    emit_osc7501 \"state=done:app={app}${{msg_part}}\"\n    ;;\n  clear)\n    emit_osc7501 'state=clear'\n    ;;\nesac\n"
    )
}

fn build_codex_hook_script(comment: &str, remote: bool) -> String {
    let guard = hook_env_guard(remote);
    format!(
        "#!/bin/sh\n# {comment}\n{guard}\n[ -w /dev/tty ] || exit 0\n\n{SH_EMIT_OSC7501}\n\n{SH_EXTRACT_MSG_B64_CODEX}\n\npayload=\"${{1:-}}\"\nmsg_part=$(extract_msg_b64 \"$payload\")\ncase \"$payload\" in\n  *approval*|*permission*|*input-required*)\n    emit_osc7501 \"state=blocked:kind=permission:app=Codex${{msg_part}}\"\n    ;;\n  *error*|*failed*)\n    emit_osc7501 \"state=error:app=Codex${{msg_part}}\"\n    ;;\n  *)\n    emit_osc7501 \"state=done:app=Codex${{msg_part}}\"\n    ;;\nesac\n"
    )
}

fn local_hook_script(kind: AgentKind) -> Option<String> {
    match kind {
        AgentKind::Claude => Some(build_stdin_hook_script(
            "Claude",
            "Bridge Claude Code hooks to Tinc OSC 7501 program status.",
            false,
        )),
        AgentKind::Agy => Some(build_stdin_hook_script(
            "Antigravity",
            "Bridge Antigravity hooks to Tinc OSC 7501 program status.",
            false,
        )),
        AgentKind::Codex => Some(build_codex_hook_script(
            "Bridge Codex CLI notify callback to Tinc OSC 7501 program status.",
            false,
        )),
        _ => None,
    }
}

/// 返回可在远程 SSH / 容器主机上直接执行的精简 OSC 7501 Hooks 安装脚本（无需远端安装 Tinc，支持 `tmux` DCS 透传）。
pub fn remote_hooks_script() -> &'static str {
    static SCRIPT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SCRIPT.get_or_init(|| {
        let claude = build_stdin_hook_script(
            "Claude",
            "Bridge remote Claude Code hooks to Tinc OSC 7501 program status.",
            true,
        );
        let agy = build_stdin_hook_script(
            "Antigravity",
            "Bridge remote Antigravity / Gemini hooks to Tinc OSC 7501 program status.",
            true,
        );
        let codex = build_codex_hook_script(
            "Bridge remote Codex CLI notify callback to Tinc OSC 7501 program status.",
            true,
        );
        format!(
            "{REMOTE_OSC7501_INSTALL_HEAD}cat <<'EOF' > \"$CLAUDE_SH\"\n{claude}EOF\n\ncat <<'EOF' > \"$AGY_SH\"\n{agy}EOF\n\ncat <<'EOF' > \"$CODEX_SH\"\n{codex}EOF\n\n{REMOTE_OSC7501_INSTALL_TAIL}"
        )
    })
}

const REMOTE_OSC7501_INSTALL_HEAD: &str = r##"#!/bin/sh
# Install lightweight Tinc OSC 7501 agent hooks on a remote host (no Tinc binary needed).
# Usage: tinc hooks --print-remote | ssh <host> sh
set -eu

HOOK_DIR="${HOME}/.config/tinc/hooks"
mkdir -p "$HOOK_DIR"

CLAUDE_SH="${HOOK_DIR}/claude-osc7501.sh"
CODEX_SH="${HOOK_DIR}/codex-osc7501.sh"
AGY_SH="${HOOK_DIR}/agy-osc7501.sh"

"##;

const REMOTE_OSC7501_INSTALL_TAIL: &str = r##"chmod +x "$CLAUDE_SH" "$AGY_SH" "$CODEX_SH"
echo "[tinc] Wrote remote OSC 7501 hook scripts to $HOOK_DIR"

install_json_hooks() {
  agent="$1"
  cfg="$2"
  script="$3"
  marker="$4"
  mkdir -p "$(dirname "$cfg")"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$agent" "$cfg" "$script" "$marker" <<'PY'
import json, os, shlex, sys, tempfile

agent, cfg, script, marker = sys.argv[1:5]
q = shlex.quote(script)
if agent == "claude":
    hooks_obj = {
        "UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"{q} working"}]}],
        "PreToolUse": [{"hooks": [{"type": "command", "command": f"{q} working"}]}],
        "Notification": [{"hooks": [{"type": "command", "command": f"{q} blocked"}]}],
        "PermissionRequest": [{"hooks": [{"type": "command", "command": f"{q} blocked"}]}],
        "Stop": [{"hooks": [{"type": "command", "command": f"{q} done"}]}],
    }
else:
    hooks_obj = {
        "BeforeAgent": [{"hooks": [{"type": "command", "command": f"{q} working"}]}],
        "BeforeTool": [{"hooks": [{"type": "command", "command": f"{q} working"}]}],
        "Notification": [{"hooks": [{"type": "command", "command": f"{q} blocked"}]}],
        "AfterAgent": [{"hooks": [{"type": "command", "command": f"{q} done"}]}],
    }

data = {}
if os.path.exists(cfg):
    with open(cfg, "r", encoding="utf-8") as f:
        raw = f.read()
    if marker in raw:
        print(f"[tinc] {agent}: hooks already present in {cfg}")
        sys.exit(0)
    if raw.strip():
        try:
            data = json.loads(raw)
        except Exception:
            print(f"[tinc] {agent}: {cfg} is not plain JSON (JSONC?); please add {script} hooks manually")
            sys.exit(0)
    if not isinstance(data, dict):
        print(f"[tinc] {agent}: unexpected JSON root in {cfg}; please add {script} hooks manually")
        sys.exit(0)
    existing_hooks = data.get("hooks")
    if isinstance(existing_hooks, dict) and existing_hooks:
        print(f"[tinc] {agent}: custom hooks already present in {cfg}; skipped overwrite")
        sys.exit(0)

data["hooks"] = hooks_obj
parent = os.path.dirname(cfg) or "."
fd, tmp = tempfile.mkstemp(prefix=".tinc-hooks-", dir=parent)
try:
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2, ensure_ascii=False)
        f.write("\n")
    os.replace(tmp, cfg)
    print(f"[tinc] {agent}: configured hooks in {cfg}")
except Exception:
    try:
        os.unlink(tmp)
    except OSError:
        pass
    raise
PY
  elif [ ! -e "$cfg" ]; then
    if [ "$agent" = "claude" ]; then
      cat <<EOF > "$cfg"
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "'$script' working"}]}],
    "PreToolUse": [{"hooks": [{"type": "command", "command": "'$script' working"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "'$script' blocked"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "'$script' blocked"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "'$script' done"}]}]
  }
}
EOF
    else
      cat <<EOF > "$cfg"
{
  "hooks": {
    "BeforeAgent": [{"hooks": [{"type": "command", "command": "'$script' working"}]}],
    "BeforeTool": [{"hooks": [{"type": "command", "command": "'$script' working"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "'$script' blocked"}]}],
    "AfterAgent": [{"hooks": [{"type": "command", "command": "'$script' done"}]}]
  }
}
EOF
    fi
    echo "[tinc] ${agent}: created ${cfg}"
  else
    echo "[tinc] ${agent}: python3 not found and ${cfg} already exists; please merge ${script} manually"
  fi
}

install_codex_notify() {
  cfg="$1"
  script="$2"
  marker="$3"
  mkdir -p "$(dirname "$cfg")"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$cfg" "$script" "$marker" <<'PY'
import json, os, re, sys, tempfile

cfg, script, marker = sys.argv[1:4]
snippet = f"notify = [{json.dumps(script)}]"
existing = ""
if os.path.exists(cfg):
    with open(cfg, "r", encoding="utf-8") as f:
        existing = f.read()
    if marker in existing:
        print(f"[tinc] codex: notify already present in {cfg}")
        sys.exit(0)
    for line in existing.splitlines():
        t = line.lstrip()
        if not t.startswith("#") and (t.startswith("notify ") or t.startswith("notify=")):
            print(f"[tinc] codex: existing notify found in {cfg}; skipped overwrite")
            sys.exit(0)

sec_match = re.search(r"\n\[", existing)
if sec_match:
    i = sec_match.start()
    merged = existing[:i] + f"\n{snippet}\n" + existing[i:]
elif existing.lstrip().startswith("["):
    merged = f"{snippet}\n\n{existing}"
else:
    sep = "" if (not existing or existing.endswith("\n")) else "\n"
    merged = f"{existing}{sep}{snippet}\n"

parent = os.path.dirname(cfg) or "."
fd, tmp = tempfile.mkstemp(prefix=".tinc-notify-", dir=parent)
try:
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        f.write(merged)
    os.replace(tmp, cfg)
    print(f"[tinc] codex: configured notify in {cfg}")
except Exception:
    try:
        os.unlink(tmp)
    except OSError:
        pass
    raise
PY
  elif [ ! -e "$cfg" ]; then
    printf 'notify = ["%s"]\n' "$script" > "$cfg"
    echo "[tinc] codex: created ${cfg}"
  else
    echo "[tinc] codex: python3 not found and ${cfg} already exists; please add notify = [\"${script}\"] manually"
  fi
}

if [ -d "${HOME}/.claude" ] || command -v claude >/dev/null 2>&1; then
  install_json_hooks "claude" "${HOME}/.claude/settings.json" "$CLAUDE_SH" "claude-osc7501.sh"
fi

if [ -d "${HOME}/.gemini" ] || command -v agy >/dev/null 2>&1 || command -v gemini >/dev/null 2>&1; then
  install_json_hooks "agy" "${HOME}/.gemini/settings.json" "$AGY_SH" "agy-osc7501.sh"
fi

if [ -d "${HOME}/.codex" ] || command -v codex >/dev/null 2>&1; then
  install_codex_notify "${HOME}/.codex/config.toml" "$CODEX_SH" "codex-osc7501.sh"
fi

echo "[tinc] Done. If running inside tmux, ensure ~/.tmux.conf has: set -g allow-passthrough on"
"##;

/// 内嵌的 Tinc Agent Skill 文档（供 `tinc skill` 输出及一键安装到各 Agent）。
pub const SKILL_MD: &str = r#"---
name: tinc
description: Control panes, run parallel tasks, wait for agent states, capture structured command output, and report OSC 7501 status inside the Tinc terminal.
---

# Tinc Terminal Control

When running inside Tinc (`TERM_PROGRAM=tinc`, `$TINC_SOCKET`, `$TINC_WINDOW`, `$TINC_PANE` are set), you can control Tinc panes via the `tinc` CLI or the built-in MCP server (`tinc mcp`):

## Commands
- `tinc ls --json` — List all windows, tabs, and panes, including their `pane` id, semantic `tag`, `cwd`, `process`, detected `agent`, and OSC 7501 `status` (`idle`, `working`, `blocked`, `done`, `error`) and `progress`.
- `tinc split [--direction h|v] [--target-tag <t>] [--tag <name>] --cwd <dir> --cmd "<command>"` — Open a horizontal (`h`, default) or vertical (`v`) split pane and optionally assign a semantic tag.
- `tinc new [--tag <name>] [--env KEY=VAL] --cwd <dir> --cmd "<command>"` — Open a new tab with an optional semantic tag and environment variables.
- `tinc rename [--pane <id> | --tag <t>] (<name> | --clear)` — Rename a tab programmatically (`--clear` resets to auto title).
- `tinc tag [--pane <id>] <name>` / `tinc tag [--pane <id>] --clear` — Set or clear a pane's semantic tag for stable addressing.
- `tinc send [--pane <id> | --tag <t> | --tags a,b] [--paste] --enter "<command>"` — Send input to a pane or batch of tagged panes (`--paste` uses bracketed paste and normalizes newlines). Add `--wait [done|blocked|error|idle|any]` for single-pane atomic wait.
- `tinc wait [--pane <id> | --panes 1,2 | --tag <t> | --tags a,b] [--mode any|all] --until done --timeout 120000` — Event-driven wait for one or multiple panes (no polling needed).
- `tinc capture [--pane <id> | --tag <t>] [--last-command] [--ansi] [--lines 200] [--json]` — Read recent output (use `--ansi` to preserve SGR styles/colors), or use `--last-command --json` to capture structured OSC 133 command metadata (`command`, `cwd`, `exit_code`, `duration_ms`, `running`, `text`).
- `tinc focus [--pane <id> | --tag <t>]` — Focus a pane in Tinc.
- `tinc close [--pane <id> | --tag <t>]` — Programmatically close a pane without confirmation dialogs.
- `tinc clear [--pane <id> | --tag <t>]` — Clear a pane's screen and scrollback buffer.
- `tinc zoom [--pane <id> | --tag <t>]` — Toggle split zoom for a pane.
- `tinc preview [--close] <file...>` — Preview one or more local files (images, PDFs, media, documents) via macOS Quick Look (`QLPreviewPanel`, supports `-` from stdin and `--close`).
- `tinc mcp [--print-config]` — Start the built-in stdio MCP server or print client MCP configuration snippets.
- `tinc hooks [--install-claude | --install-codex | --install-agy | --install-all | --print-remote]` — Install OSC 7501 status bridges for supported agents, or print a standalone remote SSH/tmux installer script (`tinc hooks --print-remote | ssh <host> sh`).
- `tinc skill [--install-claude | --install-codex | --install-agy | --install-opencode | --install-all]` — Install this Skill into supported agents.

## Reporting Program Status (OSC 7501)
Tinc natively renders OSC 7501 status indicators, progress bars, and macOS notifications:
- Working with progress: `printf '\e]7501;state=working:progress=45\e\\'`
- Waiting for user permission/question: `printf '\e]7501;state=blocked:kind=permission\e\\'`
- Finished: `printf '\e]7501;state=done\e\\'`
- Error: `printf '\e]7501;state=error\e\\'`
- Clear: `printf '\e]7501;state=clear\e\\'`
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_hooks_json_escapes_single_quotes_in_script_path() {
        let json = claude_hooks_json("/Users/O'Brien/.config/tinc/hooks/claude.sh");
        let parsed = winc_config::Json::parse(&json).expect("valid JSON");
        let root = parsed.as_object().unwrap();
        let hooks = root.get("hooks").unwrap().as_object().unwrap();
        let stop = hooks.get("Stop").unwrap().as_array().unwrap();
        let cmd = stop[0]
            .as_object()
            .unwrap()
            .get("hooks")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_object()
            .unwrap()
            .get("command")
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(
            cmd,
            "'/Users/O'\\''Brien/.config/tinc/hooks/claude.sh' done"
        );
    }

    #[test]
    fn merge_json_hooks_handles_valid_json_and_preserves_jsonc() {
        let dir = std::env::temp_dir().join(format!("tinc-agent-setup-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let settings = dir.join("settings.json");
        let script = dir.join("claude.sh");
        let snippet = claude_hooks_json(&script.to_string_lossy());

        std::fs::write(&settings, "{\n  \"theme\": \"dark\"\n}\n").unwrap();
        let msg = merge_json_hooks(&settings, &script, "claude.sh", &snippet).unwrap();
        assert!(!msg.contains("manually") && !msg.contains("手动"));
        let merged = std::fs::read_to_string(&settings).unwrap();
        assert!(winc_config::Json::parse(&merged).is_some());
        assert!(merged.contains("hooks"));

        // JSONC（带注释/尾逗号）不可盲目拼接，应保持原文件不变并提示手动合并。
        let jsonc = "{\n  \"theme\": \"dark\", // comment\n}\n";
        std::fs::write(&settings, jsonc).unwrap();
        let _ = merge_json_hooks(&settings, &script, "claude.sh", &snippet).unwrap();
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), jsonc);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_codex_toml_places_notify_before_sections() {
        let dir = std::env::temp_dir().join(format!("tinc-codex-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let config = dir.join("config.toml");
        let script = dir.join("codex.sh");
        let snippet = codex_notify_toml(&script.to_string_lossy());

        std::fs::write(&config, "[model]\nname = \"o3\"\n").unwrap();
        let _ = merge_codex_toml(&config, &script, "codex.sh", &snippet).unwrap();
        let out = std::fs::read_to_string(&config).unwrap();
        let notify_pos = out.find("notify =").unwrap();
        let section_pos = out.find("[model]").unwrap();
        assert!(notify_pos < section_pos);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_hooks_script_supports_tmux_and_valid_sh_syntax() {
        let script = remote_hooks_script();
        assert!(script.contains("7501"));
        assert!(script.contains(r"\033Ptmux;"));
        assert!(!script.contains("TERM_PROGRAM"));

        let path = std::env::temp_dir().join(format!("tinc-remote-hooks-{}.sh", std::process::id()));
        std::fs::write(&path, script).unwrap();
        let status = std::process::Command::new("sh")
            .arg("-n")
            .arg(&path)
            .status()
            .expect("invoke sh -n");
        let _ = std::fs::remove_file(&path);
        assert!(status.success(), "remote_hooks_script must pass `sh -n`");

        for kind in [AgentKind::Claude, AgentKind::Agy, AgentKind::Codex] {
            let local = local_hook_script(kind).expect("local hook script");
            assert!(local.contains("emit_osc7501"));
            assert!(local.contains("extract_msg_b64"));
            let local_path = std::env::temp_dir()
                .join(format!("tinc-local-hook-{:?}-{}.sh", kind, std::process::id()));
            std::fs::write(&local_path, &local).expect("write local hook script");
            let st = std::process::Command::new("sh")
                .arg("-n")
                .arg(&local_path)
                .status()
                .expect("invoke sh -n");
            let _ = std::fs::remove_file(&local_path);
            assert!(st.success(), "{kind:?} local hook script must pass `sh -n`");
        }
    }

    #[test]
    fn build_headless_command_covers_all_19_agents_safe_and_write_modes() {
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
                "opencode run 'fix bug'",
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
            build_headless_command(AgentKind::Claude, "claude", "fix bug", AgentPermissionMode::AllowAll, "", false),
            "claude --dangerously-skip-permissions -p 'fix bug'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Codex, "codex", "fix bug", AgentPermissionMode::AllowAll, "", false),
            "codex exec --dangerously-bypass-approvals-and-sandbox 'fix bug'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Copilot, "copilot", "fix bug", AgentPermissionMode::AllowAll, "", false),
            "copilot --allow-all -p 'fix bug'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Droid, "droid", "fix bug", AgentPermissionMode::AllowAll, "", false),
            "droid exec --skip-permissions-unsafe 'fix bug'"
        );
    }

    #[test]
    fn build_headless_command_continue_session_and_conflict_guard() {
        assert_eq!(
            build_headless_command(AgentKind::Claude, "claude", "follow up", AgentPermissionMode::Safe, "", true),
            "claude --continue -p 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::OpenCode, "opencode", "follow up", AgentPermissionMode::Safe, "", true),
            "opencode run --continue 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Codex, "codex", "follow up", AgentPermissionMode::Safe, "", true),
            "codex exec resume --last 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Kiro, "kiro-cli", "follow up", AgentPermissionMode::Safe, "", true),
            "kiro-cli chat --no-interactive --resume 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Goose, "goose", "follow up", AgentPermissionMode::Safe, "", true),
            "goose run -r -t 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::Amp, "amp", "follow up", AgentPermissionMode::Safe, "", true),
            "amp threads continue -x 'follow up'"
        );
        // 不支持续接的 Agent 静默跳过。
        assert_eq!(
            build_headless_command(AgentKind::Dsh, "dsh", "follow up", AgentPermissionMode::Safe, "", true),
            "dsh --profile headless 'follow up'"
        );
        // extra_args 已含会话/隔离参数时不再注入 --continue，避免冲突。
        assert_eq!(
            build_headless_command(AgentKind::Claude, "claude", "follow up", AgentPermissionMode::Safe, "--resume abc", true),
            "claude --resume abc -p 'follow up'"
        );
        assert_eq!(
            build_headless_command(AgentKind::OpenCode, "opencode", "follow up", AgentPermissionMode::Safe, "--session=s1", true),
            "opencode run --session=s1 'follow up'"
        );
    }

    #[test]
    fn build_agent_tui_shell_covers_bare_and_subcommand_agents() {
        let (sh, args) = build_agent_tui_shell(AgentKind::Claude, "/opt/bin/claude", Some("/bin/zsh"));
        assert_eq!(sh, "/bin/zsh");
        assert_eq!(args, vec!["-lic", "exec /opt/bin/claude"]);

        let (sh, args) = build_agent_tui_shell(AgentKind::Goose, "/opt/my bin/goose", Some("/bin/bash"));
        assert_eq!(sh, "/bin/bash");
        assert_eq!(args, vec!["-lic", "exec '/opt/my bin/goose' session"]);
        // 往返序列化/反序列化后，点击「重启」可无损恢复完整 Agent 启动参数
        let saved = crate::app::terminal::format_command_words(&sh, &args);
        assert_eq!(crate::app::terminal::command_words(&saved), Some((sh, args)));

        let (_, args) = build_agent_tui_shell(AgentKind::Dsh, "dsh", Some("/bin/zsh"));
        assert_eq!(args, vec!["-lic", "exec dsh tui"]);

        let (_, args) = build_agent_tui_shell(AgentKind::OpenCode, "", Some("/bin/zsh"));
        assert_eq!(args, vec!["-lic", "exec opencode"]);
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
            headless_command_preview(
                AgentKind::Crush,
                AgentPermissionMode::Safe,
                "--debug"
            ),
            "crush --debug run '<prompt>'"
        );
    }

    #[test]
    fn resolve_agent_binary_in_dirs_respects_priority_order() {
        let dir = std::env::temp_dir().join(format!("tinc-resolve-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let make_exec = |name: &str| {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };

        // 仅存在次选名时返回次选名
        make_exec("gemini");
        make_exec("cursor-agent");
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Agy, std::slice::from_ref(&dir)),
            Some("gemini".to_owned())
        );
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::GrokBuild, std::slice::from_ref(&dir)),
            Some("cursor-agent".to_owned())
        );

        // 首选名出现后优先命中首选名
        make_exec("agy");
        make_exec("grok");
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Agy, std::slice::from_ref(&dir)),
            Some("agy".to_owned())
        );
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::GrokBuild, std::slice::from_ref(&dir)),
            Some("grok".to_owned())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_agent_binary_in_dirs_requires_an_executable_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("tinc-exec-only-installed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pi")).unwrap();
        // 同名目录 / 不可执行文件都不算已安装。
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Pi, std::slice::from_ref(&dir)),
            None
        );
        std::fs::remove_dir(dir.join("pi")).unwrap();
        let path = dir.join("pi");
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Pi, std::slice::from_ref(&dir)),
            None
        );

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Pi, std::slice::from_ref(&dir)),
            Some("pi".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
