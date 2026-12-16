//! 多 AI Coding Agent（Claude Code / Codex / Antigravity / OpenCode）的
//! Hooks、Skill 与 MCP 配置探测、生成与一键安装逻辑。
//!
//! 供 `tinc hooks`、`tinc skill`、`tinc mcp` CLI 子命令与设置页「集成」面板共用。

use std::path::{Path, PathBuf};

use crate::i18n::{is_en, is_zh_hant, tr};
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
    /// Cursor CLI (`~/.cursor/`).
    Cursor,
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
        AgentKind::Cursor,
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
            Self::Cursor => "Cursor CLI",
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
            Self::Cursor => "cursor",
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
            "cursor-cli" => Some(Self::Cursor),
            "qwen-code" => Some(Self::Qwen),
            "kimi-cli" => Some(Self::Kimi),
            "factory" | "factory-droid" => Some(Self::Droid),
            "cline-cli" => Some(Self::Cline),
            "open-hands" => Some(Self::OpenHands),
            "deepseek" => Some(Self::Dsh),
            _ => None,
        }
    }

    /// 内嵌的单色 SVG 图标源码（位于 `crates/tinc-app/assets/agents/`）。
    pub fn svg_source(self) -> &'static str {
        match self {
            Self::Claude => include_str!("../assets/agents/claude.svg"),
            Self::Codex => include_str!("../assets/agents/codex.svg"),
            Self::Agy => include_str!("../assets/agents/agy.svg"),
            Self::OpenCode => include_str!("../assets/agents/opencode.svg"),
            Self::Copilot => include_str!("../assets/agents/copilot.svg"),
            Self::Cursor => include_str!("../assets/agents/cursor.svg"),
            Self::Qwen => include_str!("../assets/agents/qwen.svg"),
            Self::Kimi => include_str!("../assets/agents/kimi.svg"),
            Self::Aider => include_str!("../assets/agents/aider.svg"),
            Self::Goose => include_str!("../assets/agents/goose.svg"),
            Self::Amp => include_str!("../assets/agents/amp.svg"),
            Self::Crush => include_str!("../assets/agents/crush.svg"),
            Self::Droid => include_str!("../assets/agents/droid.svg"),
            Self::Cline => include_str!("../assets/agents/cline.svg"),
            Self::Kiro => include_str!("../assets/agents/kiro.svg"),
            Self::OpenHands => include_str!("../assets/agents/openhands.svg"),
            Self::Dsh => include_str!("../assets/agents/dsh.svg"),
            Self::Pi => include_str!("../assets/agents/pi.svg"),
            Self::Pig => include_str!("../assets/agents/pig.svg"),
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
            Self::Cursor => &["cursor-agent"],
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

    /// 对应宿主配置根目录。
    pub fn config_dir(self, home: &Path) -> PathBuf {
        match self {
            Self::Claude => home.join(".claude"),
            Self::Codex => home.join(".codex"),
            Self::Agy => home.join(".gemini"),
            Self::OpenCode => home.join(".config").join("opencode"),
            Self::Copilot => home.join(".copilot"),
            Self::Cursor => home.join(".cursor"),
            Self::Qwen => home.join(".qwen"),
            Self::Kimi => home.join(".kimi"),
            Self::Aider => home.join(".aider"),
            Self::Goose => home.join(".config").join("goose"),
            Self::Amp => home.join(".config").join("amp"),
            Self::Crush => home.join(".config").join("crush"),
            Self::Droid => home.join(".factory"),
            Self::Cline => home.join(".cline"),
            Self::Kiro => home.join(".kiro"),
            Self::OpenHands => home.join(".openhands"),
            Self::Dsh => home.join(".dsh"),
            Self::Pi => home.join(".pi"),
            Self::Pig => home.join(".pig"),
        }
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

/// 检测指定 Agent 是否已安装在本机（可执行文件存在 || 对应配置目录存在）。
pub fn is_agent_installed(kind: AgentKind) -> bool {
    let home = home_dir().ok();
    if let Some(ref h) = home
        && kind.config_dir(h).is_dir()
    {
        return true;
    }
    let dirs = search_path_dirs(home.as_deref());
    for bin in kind.binary_names() {
        if crate::paths::find_in_dirs(bin, dirs.iter().map(PathBuf::as_path)).is_some() {
            return true;
        }
    }
    false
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
        AgentKind::Cursor => home.join(".cursor").join("skills").join("tinc").join("SKILL.md"),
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
        std::fs::create_dir_all(parent).map_err(|e| if is_en() { format!("Failed to create directory: {e}") } else if is_zh_hant() { format!("建立目錄失敗：{e}") } else { format!("创建目录失败：{e}") })?;
    }
    crate::paths::write_atomic(&target, SKILL_MD, false).map_err(|e| if is_en() { format!("Failed to write Skill: {e}") } else if is_zh_hant() { format!("寫入 Skill 失敗：{e}") } else { format!("写入 Skill 失败：{e}") })?;
    Ok(if is_en() { format!("Installed {} Skill: {}", kind.display_name(), target.display()) } else if is_zh_hant() { format!("已安裝 {} Skill：{}", kind.display_name(), target.display()) } else { format!("已安装 {} Skill：{}", kind.display_name(), target.display()) })
}

/// 生成指定 Agent 的 Hooks / Notify 配置片段（不修改文件）。
///
/// # Errors
///
/// 当 `$HOME` 缺失或该 Agent 不使用 Hooks 桥接脚本时返回错误描述。
pub fn hooks_snippet(kind: AgentKind) -> Result<(PathBuf, String), String> {
    let home = home_dir()?;
    let Some((script_path, _, _)) = hook_paths(&home, kind) else {
        return Err(if is_en() { format!("{} does not need a Hooks bridge script; install Skill directly", kind.display_name()) } else if is_zh_hant() { format!("{} 暫不需要 Hooks 橋接指令碼，請直接安裝 Skill", kind.display_name()) } else { format!("{} 暂无需 Hooks 桥接脚本，请直接安装 Skill", kind.display_name()) });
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
        return Err(if is_en() { format!("{} does not need a Hooks bridge script", kind.display_name()) } else if is_zh_hant() { format!("{} 暫不需要 Hooks 橋接指令碼", kind.display_name()) } else { format!("{} 暂无需 Hooks 桥接脚本", kind.display_name()) });
    };
    if let Some(parent) = script_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| if is_en() { format!("Failed to create directory: {e}") } else if is_zh_hant() { format!("建立目錄失敗：{e}") } else { format!("创建目录失败：{e}") })?;
    }
    let script_body = match kind {
        AgentKind::Claude => CLAUDE_OSC7501_SH,
        AgentKind::Codex => CODEX_OSC7501_SH,
        AgentKind::Agy => AGY_OSC7501_SH,
        _ => return Err(tr("不支持的 Agent", "Unsupported Agent").to_owned()),
    };
    crate::paths::write_atomic(&script_path, script_body, false).map_err(|e| if is_en() { format!("Failed to write bridge script: {e}") } else if is_zh_hant() { format!("寫入橋接指令碼失敗：{e}") } else { format!("写入桥接脚本失败：{e}") })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755));
    }

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| if is_en() { format!("Failed to create config directory: {e}") } else if is_zh_hant() { format!("建立設定目錄失敗：{e}") } else { format!("创建配置目录失败：{e}") })?;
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
                return Ok(if is_en() {
                    format!(
                        "Updated bridge script: {} (Tinc Hooks already present in {})",
                        script_path.display(),
                        settings_path.display()
                    )
                } else if is_zh_hant() {
                    format!(
                        "已更新橋接指令碼：{}（{} 中已存在 Tinc Hooks 設定）",
                        script_path.display(),
                        settings_path.display()
                    )
                } else {
                    format!(
                        "已更新桥接脚本：{}（{} 中已存在 Tinc Hooks 配置）",
                        script_path.display(),
                        settings_path.display()
                    )
                });
            }
            if let Some(winc_config::Json::Object(obj)) = winc_config::Json::parse(&existing) {
                if obj.iter().any(|(k, _)| k == "hooks") {
                    return Ok(if is_en() {
                        format!(
                            "Wrote bridge script: {}. Custom hooks detected in {}; please merge manually to avoid overwriting:\n\n{snippet}",
                            script_path.display(),
                            settings_path.display()
                        )
                    } else if is_zh_hant() {
                        format!(
                            "已寫入橋接指令碼：{}。偵測到 {} 已有自訂 hooks 欄位，為避免覆寫請手動合併：\n\n{snippet}",
                            script_path.display(),
                            settings_path.display()
                        )
                    } else {
                        format!(
                            "已写入桥接脚本：{}。检测到 {} 已有自定义 hooks 字段，为避免覆盖请手动合并：\n\n{snippet}",
                            script_path.display(),
                            settings_path.display()
                        )
                    });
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
                        if is_en() {
                            format!("Failed to write {}: {e}", settings_path.display())
                        } else if is_zh_hant() {
                            format!("寫入 {} 失敗：{e}", settings_path.display())
                        } else {
                            format!("写入 {} 失败：{e}", settings_path.display())
                        }
                    })?;
                    return Ok(if is_en() {
                        format!(
                            "Installed bridge script {} and updated {}",
                            script_path.display(),
                            settings_path.display()
                        )
                    } else if is_zh_hant() {
                        format!(
                            "已安裝橋接指令碼 {} 並更新 {}",
                            script_path.display(),
                            settings_path.display()
                        )
                    } else {
                        format!(
                            "已安装桥接脚本 {} 并更新 {}",
                            script_path.display(),
                            settings_path.display()
                        )
                    });
                }
            }
            Ok(if is_en() {
                format!(
                    "Wrote bridge script: {}. Please add the following config to {} manually:\n\n{snippet}",
                    script_path.display(),
                    settings_path.display()
                )
            } else if is_zh_hant() {
                format!(
                    "已寫入橋接指令碼：{}。請將以下設定手動加入 {}：\n\n{snippet}",
                    script_path.display(),
                    settings_path.display()
                )
            } else {
                format!(
                    "已写入桥接脚本：{}。请将以下配置手动加入 {}：\n\n{snippet}",
                    script_path.display(),
                    settings_path.display()
                )
            })
        }
        Err(_) => {
            crate::paths::write_atomic(settings_path, &format!("{snippet}\n"), false).map_err(|e| {
                if is_en() {
                    format!("Failed to create {}: {e}", settings_path.display())
                } else if is_zh_hant() {
                    format!("建立 {} 失敗：{e}", settings_path.display())
                } else {
                    format!("创建 {} 失败：{e}", settings_path.display())
                }
            })?;
            Ok(if is_en() {
                format!(
                    "Installed bridge script {} and created {}",
                    script_path.display(),
                    settings_path.display()
                )
            } else if is_zh_hant() {
                format!(
                    "已安裝橋接指令碼 {} 並建立 {}",
                    script_path.display(),
                    settings_path.display()
                )
            } else {
                format!(
                    "已安装桥接脚本 {} 并创建 {}",
                    script_path.display(),
                    settings_path.display()
                )
            })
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
                return Ok(if is_en() {
                    format!(
                        "Updated bridge script: {} (Tinc notify already present in {})",
                        script_path.display(),
                        config_path.display()
                    )
                } else if is_zh_hant() {
                    format!(
                        "已更新橋接指令碼：{}（{} 中已存在 Tinc notify 設定）",
                        script_path.display(),
                        config_path.display()
                    )
                } else {
                    format!(
                        "已更新桥接脚本：{}（{} 中已存在 Tinc notify 配置）",
                        script_path.display(),
                        config_path.display()
                    )
                });
            }
            let has_notify = existing.lines().any(|line| {
                let t = line.trim_start();
                !t.starts_with('#') && (t.starts_with("notify ") || t.starts_with("notify="))
            });
            if has_notify {
                return Ok(if is_en() {
                    format!(
                        "Wrote bridge script: {}. Existing notify config detected in {}; please merge manually:\n\n{snippet}",
                        script_path.display(),
                        config_path.display()
                    )
                } else if is_zh_hant() {
                    format!(
                        "已寫入橋接指令碼：{}。偵測到 {} 已有 notify 設定，為避免覆寫請手動合併：\n\n{snippet}",
                        script_path.display(),
                        config_path.display()
                    )
                } else {
                    format!(
                        "已写入桥接脚本：{}。检测到 {} 已有 notify 配置，为避免覆盖请手动合并：\n\n{snippet}",
                        script_path.display(),
                        config_path.display()
                    )
                });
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
                if is_en() {
                    format!("Failed to write {}: {e}", config_path.display())
                } else if is_zh_hant() {
                    format!("寫入 {} 失敗：{e}", config_path.display())
                } else {
                    format!("写入 {} 失败：{e}", config_path.display())
                }
            })?;
            Ok(if is_en() {
                format!(
                    "Installed bridge script {} and updated {}",
                    script_path.display(),
                    config_path.display()
                )
            } else if is_zh_hant() {
                format!(
                    "已安裝橋接指令碼 {} 並更新 {}",
                    script_path.display(),
                    config_path.display()
                )
            } else {
                format!(
                    "已安装桥接脚本 {} 并更新 {}",
                    script_path.display(),
                    config_path.display()
                )
            })
        }
        Err(_) => {
            crate::paths::write_atomic(config_path, &format!("{snippet}\n"), false).map_err(|e| {
                if is_en() {
                    format!("Failed to create {}: {e}", config_path.display())
                } else if is_zh_hant() {
                    format!("建立 {} 失敗：{e}", config_path.display())
                } else {
                    format!("创建 {} 失败：{e}", config_path.display())
                }
            })?;
            Ok(if is_en() {
                format!(
                    "Installed bridge script {} and created {}",
                    script_path.display(),
                    config_path.display()
                )
            } else if is_zh_hant() {
                format!(
                    "已安裝橋接指令碼 {} 並建立 {}",
                    script_path.display(),
                    config_path.display()
                )
            } else {
                format!(
                    "已安装桥接脚本 {} 并创建 {}",
                    script_path.display(),
                    config_path.display()
                )
            })
        }
    }
}

/// 返回复制到剪贴板的标准 MCP JSON 配置片段（适用于 Claude Code / Antigravity / Cursor）。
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

## 2. Claude Code / Antigravity / Cursor (JSON config)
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

## 2. Claude Code / Antigravity / Cursor（JSON 配置）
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

const CLAUDE_OSC7501_SH: &str = r#"#!/bin/sh
# Bridge Claude Code hooks to Tinc OSC 7501 program status.
[ "${TERM_PROGRAM:-}" = "tinc" ] || exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

case "${1:-}" in
  working)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=working:app=Claude${msg_part}"
    ;;
  blocked)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=blocked:kind=permission:app=Claude${msg_part}"
    ;;
  done)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=done:app=Claude${msg_part}"
    ;;
  clear)
    emit_osc7501 'state=clear'
    ;;
esac
"#;

const AGY_OSC7501_SH: &str = r#"#!/bin/sh
# Bridge Antigravity hooks to Tinc OSC 7501 program status.
[ "${TERM_PROGRAM:-}" = "tinc" ] || exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

case "${1:-}" in
  working)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=working:app=Antigravity${msg_part}"
    ;;
  blocked)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=blocked:kind=permission:app=Antigravity${msg_part}"
    ;;
  done)
    msg_part=$(extract_msg_b64)
    emit_osc7501 "state=done:app=Antigravity${msg_part}"
    ;;
  clear)
    emit_osc7501 'state=clear'
    ;;
esac
"#;

const CODEX_OSC7501_SH: &str = r#"#!/bin/sh
# Bridge Codex CLI notify callback to Tinc OSC 7501 program status.
[ "${TERM_PROGRAM:-}" = "tinc" ] || exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

payload="${1:-}"
msg_part=$(extract_msg_b64 "$payload")
case "$payload" in
  *approval*|*permission*|*input-required*)
    emit_osc7501 "state=blocked:kind=permission:app=Codex${msg_part}"
    ;;
  *error*|*failed*)
    emit_osc7501 "state=error:app=Codex${msg_part}"
    ;;
  *)
    emit_osc7501 "state=done:app=Codex${msg_part}"
    ;;
esac
"#;

/// 返回可在远程 SSH / 容器主机上直接执行的精简 OSC 7501 Hooks 安装脚本（无需远端安装 Tinc，支持 `tmux` DCS 透传）。
pub fn remote_hooks_script() -> &'static str {
    REMOTE_OSC7501_INSTALL_SH
}

const REMOTE_OSC7501_INSTALL_SH: &str = r##"#!/bin/sh
# Install lightweight Tinc OSC 7501 agent hooks on a remote host (no Tinc binary needed).
# Usage: tinc hooks --print-remote | ssh <host> sh
set -eu

HOOK_DIR="${HOME}/.config/tinc/hooks"
mkdir -p "$HOOK_DIR"

CLAUDE_SH="${HOOK_DIR}/claude-osc7501.sh"
CODEX_SH="${HOOK_DIR}/codex-osc7501.sh"
AGY_SH="${HOOK_DIR}/agy-osc7501.sh"

cat <<'EOF' > "$CLAUDE_SH"
#!/bin/sh
# Bridge remote Claude Code hooks to Tinc OSC 7501 program status.
[ "${TINC_OSC7501:-1}" = "0" ] && exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

case "${1:-}" in
  working) msg_part=$(extract_msg_b64); emit_osc7501 "state=working:app=Claude${msg_part}" ;;
  blocked) msg_part=$(extract_msg_b64); emit_osc7501 "state=blocked:kind=permission:app=Claude${msg_part}" ;;
  done)    msg_part=$(extract_msg_b64); emit_osc7501 "state=done:app=Claude${msg_part}" ;;
  clear)   emit_osc7501 'state=clear' ;;
esac
EOF

cat <<'EOF' > "$AGY_SH"
#!/bin/sh
# Bridge remote Antigravity / Gemini hooks to Tinc OSC 7501 program status.
[ "${TINC_OSC7501:-1}" = "0" ] && exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

case "${1:-}" in
  working) msg_part=$(extract_msg_b64); emit_osc7501 "state=working:app=Antigravity${msg_part}" ;;
  blocked) msg_part=$(extract_msg_b64); emit_osc7501 "state=blocked:kind=permission:app=Antigravity${msg_part}" ;;
  done)    msg_part=$(extract_msg_b64); emit_osc7501 "state=done:app=Antigravity${msg_part}" ;;
  clear)   emit_osc7501 'state=clear' ;;
esac
EOF

cat <<'EOF' > "$CODEX_SH"
#!/bin/sh
# Bridge remote Codex CLI notify callback to Tinc OSC 7501 program status.
[ "${TINC_OSC7501:-1}" = "0" ] && exit 0
[ -w /dev/tty ] || exit 0

emit_osc7501() {
  if [ -n "${TMUX:-}" ]; then
    printf '\033Ptmux;\033\033]7501;%s\033\033\\\033\\' "$1" > /dev/tty
  else
    printf '\033]7501;%s\033\\' "$1" > /dev/tty
  fi
}

extract_msg_b64() {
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
}

payload="${1:-}"
msg_part=$(extract_msg_b64 "$payload")
case "$payload" in
  *approval*|*permission*|*input-required*)
    emit_osc7501 "state=blocked:kind=permission:app=Codex${msg_part}"
    ;;
  *error*|*failed*)
    emit_osc7501 "state=error:app=Codex${msg_part}"
    ;;
  *)
    emit_osc7501 "state=done:app=Codex${msg_part}"
    ;;
esac
EOF

chmod +x "$CLAUDE_SH" "$AGY_SH" "$CODEX_SH"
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
- `tinc cat [-n] [-l <lang>] [--color auto|always|never] [file...]` — Print files or stdin with syntax highlighting matching Tinc's active theme (auto-disables color when piped; supports `--list-languages`).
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
    }
}
