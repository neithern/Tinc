//! 多 AI Coding Agent 统一抽象、探测、命令构造与集成安装模块。
//!
//! 子模块划分：
//! - [`command`]：交互式 TUI、独立 `acp-tty` 与行内无交互（headless）命令构造及权限/续接策略；
//! - [`setup`]：Skill、OSC 7501 Hooks 与 MCP 配置探测及一键安装。

pub(crate) mod command;
pub(crate) mod setup;

use std::path::{Path, PathBuf};

use crate::i18n::tr;

/// `acp-tty` 发出的工具调用命令块首字符前缀（供 Tinc 识别并默认自动折叠多行工具块）。
pub(crate) const TOOL_BLOCK_PREFIX: char = '▸';

pub(crate) use command::{
    AgentPermissionMode, extra_args_has_session_flag, headless_command_preview,
    resolve_agent_tui_shell, resolve_custom_agent_tui_shell, resolve_headless_command,
};
pub(crate) use setup::{
    SKILL_MD, detect_installed_agents, hooks_snippet, install_all_for, install_hooks,
    install_skill, mcp_full_config_doc, mcp_json_snippet, remote_hooks_script,
};

/// 支持自动集成的核心内置 AI Coding Agent 类型（其余长尾 CLI / ACP Agent 通过自定义 Agent 添加）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    /// Anthropic Claude Code (`~/.claude/`).
    Claude = 0,
    /// `OpenAI Codex CLI` (`~/.codex/`).
    Codex = 1,
    /// `Antigravity` (`~/.gemini/`).
    Agy = 2,
    /// `OpenCode` (`~/.config/opencode/`).
    OpenCode = 3,
    /// GitHub Copilot CLI (`~/.copilot/`).
    Copilot = 4,
    /// `DeepSeek` Harness (`dsh`，交互式 TUI 通过内置 `acp-tty --cmd` 桥接运行，`~/.dsh/`).
    Dsh = 5,
    /// `Qoder CLI` (`qodercli` / `qoder`，`~/.qoder/`).
    Qoder = 6,
    /// `Pi Coding Agent`（`pi`，兼容别名 `pig`，`~/.pi/`）.
    Pi = 7,
    /// Grok Build CLI（原 Cursor CLI，`~/.grok/`）。
    GrokBuild = 8,
    /// Kimi CLI (`~/.kimi/`).
    Kimi = 9,
}

/// 单个 Agent 的静态声明式元数据（集中维护，避免多路 `match` 分散在各处）。
pub(crate) struct AgentSpec {
    pub display_name: &'static str,
    pub cli_flag: &'static str,
    pub binary_names: &'static [&'static str],
    pub supports_hooks: bool,
    pub headless_continue_flag: Option<&'static str>,
    pub shared_write_permission_flag: Option<&'static str>,
    /// 相对 `$HOME` 的 `skills` 目录路径段（调用方统一追加 `tinc/SKILL.md`）。
    pub skill_dir_parts: &'static [&'static str],
}

const SPECS: [AgentSpec; 10] = [
    // Claude
    AgentSpec {
        display_name: "Claude Code",
        cli_flag: "claude",
        binary_names: &["claude"],
        supports_hooks: true,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: None,
        skill_dir_parts: &[".claude", "skills"],
    },
    // Codex
    AgentSpec {
        display_name: "Codex CLI",
        cli_flag: "codex",
        binary_names: &["codex"],
        supports_hooks: true,
        headless_continue_flag: None,
        shared_write_permission_flag: None,
        skill_dir_parts: &[".codex", "skills"],
    },
    // Agy
    AgentSpec {
        display_name: "Antigravity",
        cli_flag: "agy",
        binary_names: &["agy", "gemini"],
        supports_hooks: true,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: Some("--dangerously-skip-permissions"),
        skill_dir_parts: &[".gemini", "skills"],
    },
    // OpenCode
    AgentSpec {
        display_name: "OpenCode",
        cli_flag: "opencode",
        binary_names: &["opencode"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: Some("--auto"),
        skill_dir_parts: &[".config", "opencode", "skills"],
    },
    // Copilot
    AgentSpec {
        display_name: "Copilot CLI",
        cli_flag: "copilot",
        binary_names: &["copilot"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: None,
        skill_dir_parts: &[".copilot", "skills"],
    },
    // Dsh
    AgentSpec {
        display_name: "DeepSeek",
        cli_flag: "dsh",
        binary_names: &["dsh"],
        supports_hooks: false,
        headless_continue_flag: None,
        shared_write_permission_flag: Some("--permission-mode workspace-write"),
        skill_dir_parts: &[".dsh", "skills"],
    },
    // Qoder
    AgentSpec {
        display_name: "Qoder",
        cli_flag: "qoder",
        binary_names: &["qodercli", "qoder"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: Some("--yolo"),
        skill_dir_parts: &[".qoder", "skills"],
    },
    // Pi (with `pig` alias)
    AgentSpec {
        display_name: "Pi",
        cli_flag: "pi",
        binary_names: &["pi", "pig"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: None,
        skill_dir_parts: &[".pi", "agent", "skills"],
    },
    // GrokBuild
    AgentSpec {
        display_name: "Grok Build",
        cli_flag: "grok",
        binary_names: &["grok", "cursor-agent"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: Some("--always-approve"),
        skill_dir_parts: &[".grok", "skills"],
    },
    // Kimi
    AgentSpec {
        display_name: "Kimi CLI",
        cli_flag: "kimi",
        binary_names: &["kimi"],
        supports_hooks: false,
        headless_continue_flag: Some("--continue"),
        shared_write_permission_flag: Some("--yolo"),
        skill_dir_parts: &[".kimi", "skills"],
    },
];

impl AgentKind {
    /// 全部内置支持的核心 Agent（按设置页展示顺序）。
    pub const ALL: [AgentKind; 10] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::Copilot,
        AgentKind::Dsh,
        AgentKind::Qoder,
        AgentKind::Pi,
        AgentKind::GrokBuild,
        AgentKind::Kimi,
    ];

    pub(crate) const fn spec(self) -> &'static AgentSpec {
        &SPECS[self as usize]
    }

    /// 界面展示名称。
    pub const fn display_name(self) -> &'static str {
        self.spec().display_name
    }

    /// 对应 CLI 参数短名（如 `--install-<cli_flag>`）。
    pub const fn cli_flag(self) -> &'static str {
        self.spec().cli_flag
    }

    /// 按 CLI 参数短名解析 `AgentKind`。
    pub fn from_cli_flag(flag: &str) -> Option<Self> {
        match flag {
            "deepseek" | "dsh-tty" => return Some(Self::Dsh),
            "antigravity" | "gemini" => return Some(Self::Agy),
            "qodercli" | "qoder-cli" => return Some(Self::Qoder),
            "pig" => return Some(Self::Pi),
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
            "deepseek" | "dsh-tty" | "deepseek (tty)" => Some(Self::Dsh),
            "qoder-cli" => Some(Self::Qoder),
            "grok-build" | "grok-cli" | "cursor" | "cursor-cli" => Some(Self::GrokBuild),
            "kimi-cli" => Some(Self::Kimi),
            _ => None,
        }
    }

    /// 是否支持 Hooks / Notify 状态桥接。
    pub const fn supports_hooks(self) -> bool {
        self.spec().supports_hooks
    }

    /// 对应 CLI 可执行文件候选名称。
    pub const fn binary_names(self) -> &'static [&'static str] {
        self.spec().binary_names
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

pub(crate) fn home_dir() -> Result<PathBuf, String> {
    crate::paths::cached_home()
        .map(PathBuf::from)
        .ok_or_else(|| tr("未找到 HOME 环境变量", "HOME environment variable not set").to_owned())
}

/// 构造可执行文件搜索目录列表：合并当前 `PATH` 与 macOS GUI 进程默认缺失的常用安装目录。
pub(crate) fn search_path_dirs(home: Option<&Path>) -> Vec<PathBuf> {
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
        // 这两个安装器只把目录写进交互式 `.zshrc`，GUI 进程的 PATH 不含它们。
        push_unique(home.join(".gemini").join("bin"));
        push_unique(home.join(".grok").join("bin"));
        push_unique(home.join(".npm-global").join("bin"));
        push_unique(home.join(".volta").join("bin"));
        push_unique(home.join(".bun").join("bin"));
        push_unique(home.join(".cargo").join("bin"));
    }
    dirs
}

/// 按候选顺序在指定目录列表中查找指定 Agent 真实存在的可执行文件，返回 `(候选命令名, 完整路径)`。
fn find_agent_binary_in_dirs(kind: AgentKind, dirs: &[PathBuf]) -> Option<(&'static str, PathBuf)> {
    for &bin in kind.binary_names() {
        if let Some(path) = crate::paths::find_in_dirs(bin, dirs.iter().map(PathBuf::as_path)) {
            return Some((bin, path));
        }
    }
    None
}

/// 查找与当前 `tinc` 同目录（穿透符号链接）或位于 `$PATH` / 常见安装目录中的独立 `acp-tty` 可执行文件。
pub(crate) fn resolve_acp_tty_binary() -> Option<PathBuf> {
    static ACP_TTY_BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(cached) = ACP_TTY_BINARY.get()
        && crate::paths::is_executable_file(cached)
    {
        return Some(cached.clone());
    }
    if let Ok(exe) = std::env::current_exe() {
        let real = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(sibling) = real.parent().map(|d| d.join("acp-tty"))
            && crate::paths::is_executable_file(&sibling)
        {
            let _ = ACP_TTY_BINARY.set(sibling.clone());
            return Some(sibling);
        }
    }
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    let resolved = crate::paths::find_in_dirs("acp-tty", dirs.iter().map(PathBuf::as_path))?;
    let _ = ACP_TTY_BINARY.set(resolved.clone());
    Some(resolved)
}

/// 使用预先构建好的 `dirs` 检测指定 Agent 是否已安装（供批量探测复用，避免重复切分 `$PATH`）。
///
/// 所有内置 Agent 均仅做零子进程的文件存在性与可执行权限检查，避免初始化菜单时阻塞。
pub(crate) fn is_agent_installed_in(kind: AgentKind, dirs: &[PathBuf]) -> bool {
    find_agent_binary_in_dirs(kind, dirs).is_some()
}

/// 检测指定 Agent 是否已安装在本机（在 `$PATH` 与常见安装目录中查找候选可执行文件）。
///
/// 不以配置目录（如 `~/.claude`）作为安装依据，避免软件卸载残留导致误判。
#[allow(dead_code)]
pub fn is_agent_installed(kind: AgentKind) -> bool {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    is_agent_installed_in(kind, &dirs)
}

/// 在给定目录列表中解析指定 Agent 的完整可执行路径。
pub(crate) fn resolve_agent_binary_path_in_dirs(
    kind: AgentKind,
    dirs: &[PathBuf],
) -> Option<PathBuf> {
    find_agent_binary_in_dirs(kind, dirs).map(|(_, path)| path)
}

/// 按 `$PATH` 与常见安装目录解析指定 Agent 的完整可执行路径；未命中时返回 `None`。
///
/// headless 命令与 TUI 启动都用完整路径，避免“检测命中兜底目录，却依赖交互式 shell PATH 才能执行”的不一致。
pub(crate) fn resolve_agent_binary_path(kind: AgentKind) -> Option<PathBuf> {
    let home = home_dir().ok();
    let dirs = search_path_dirs(home.as_deref());
    resolve_agent_binary_path_in_dirs(kind, &dirs)
}

/// 将已安装 Agent 列表编码为紧凑位掩码。
pub(crate) fn installed_agents_mask(agents: &[(AgentKind, AgentStatus)]) -> u32 {
    agents.iter().fold(0u32, |mask, (kind, _)| mask | kind.bit())
}

/// 按 [`AgentKind::ALL`] 顺序返回位掩码中首个已安装的 Agent。
pub(crate) fn first_agent_in_mask(mask: u32) -> Option<AgentKind> {
    AgentKind::ALL.into_iter().find(|kind| (mask & kind.bit()) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 既有测试按可执行文件名断言；生产路径解析已改为完整路径。
    fn resolve_agent_binary_in_dirs(kind: AgentKind, dirs: &[PathBuf]) -> Option<String> {
        resolve_agent_binary_path_in_dirs(kind, dirs).and_then(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
    }

    #[test]
    fn agent_specs_index_matches_all_variants() {
        assert_eq!(AgentKind::ALL.len(), SPECS.len());
        for (idx, &kind) in AgentKind::ALL.iter().enumerate() {
            assert_eq!(kind as usize, idx, "discriminant mismatch for {kind:?}");
            assert!(!kind.display_name().is_empty());
            assert!(!kind.cli_flag().is_empty());
            assert!(!kind.binary_names().is_empty());
            assert!(!kind.spec().skill_dir_parts.is_empty());
        }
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
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Agy, std::slice::from_ref(&dir)),
            Some("gemini".to_owned())
        );

        // 首选名出现后优先命中首选名
        make_exec("agy");
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Agy, std::slice::from_ref(&dir)),
            Some("agy".to_owned())
        );

        // `pig` 作为 `pi` 的次选别名：仅有 `pig` 时命中 `pig`，存在 `pi` 时优先命中 `pi`
        make_exec("pig");
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Pi, std::slice::from_ref(&dir)),
            Some("pig".to_owned())
        );
        make_exec("pi");
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Pi, std::slice::from_ref(&dir)),
            Some("pi".to_owned())
        );
        assert_eq!(AgentKind::from_cli_flag("pig"), Some(AgentKind::Pi));
        assert_eq!(AgentKind::from_name("pig"), Some(AgentKind::Pi));
        assert_eq!(AgentKind::from_cli_flag("qodercli"), Some(AgentKind::Qoder));
        assert_eq!(AgentKind::from_name("qoder"), Some(AgentKind::Qoder));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_agent_binary_in_dirs_requires_an_executable_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("tinc-exec-only-installed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("claude")).unwrap();
        // 同名目录 / 不可执行文件都不算已安装。
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Claude, std::slice::from_ref(&dir)),
            None
        );
        std::fs::remove_dir(dir.join("claude")).unwrap();
        let path = dir.join("claude");
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Claude, std::slice::from_ref(&dir)),
            None
        );

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resolve_agent_binary_in_dirs(AgentKind::Claude, std::slice::from_ref(&dir)),
            Some("claude".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_path_dirs_includes_shell_rc_only_agent_installs() {
        let home = Path::new("/tmp/tinc-review-home");
        let dirs = search_path_dirs(Some(home));
        assert!(dirs.contains(&home.join(".gemini").join("bin")));
        assert!(dirs.contains(&home.join(".grok").join("bin")));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_agent_binary_path_in_dirs_returns_full_executable_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tinc-agent-full-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agy");
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resolve_agent_binary_path_in_dirs(AgentKind::Agy, std::slice::from_ref(&dir)),
            Some(path)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
