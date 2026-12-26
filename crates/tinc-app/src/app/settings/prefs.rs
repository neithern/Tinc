//! Tinc 独立交互偏好模型与 `config.json` 内 `"tinc"` 节稀疏持久化（下拉终端、快捷键、Agent 通知、OSC 52、响铃等）。

use std::collections::BTreeMap;

use super::*;

/// 全局下拉终端热键选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickTerminalHotkey {
    /// 关闭全局热键。
    Off,
    /// `⌃ + 反引号`（Control + 反引号）。
    CtrlGrave,
    /// `⌥Space`（Option + 空格）。
    OptionSpace,
    /// `⌃Space`（Control + 空格）。
    CtrlSpace,
}

impl QuickTerminalHotkey {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::CtrlGrave => "ctrl_grave",
            Self::OptionSpace => "option_space",
            Self::CtrlSpace => "ctrl_space",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "option_space" => Self::OptionSpace,
            "ctrl_space" => Self::CtrlSpace,
            _ => Self::CtrlGrave,
        }
    }

    /// 平台默认热键。
    pub(crate) fn platform_default() -> Self {
        if cfg!(target_os = "macos") {
            Self::CtrlGrave
        } else {
            Self::Off
        }
    }
}

/// 下拉终端在屏幕上的停靠/弹出位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickTerminalPosition {
    /// 贴顶居中（默认）。
    Top,
    /// 贴底居中。
    Bottom,
    /// 贴左全高。
    Left,
    /// 贴右全高。
    Right,
    /// 屏幕居中。
    Center,
}

impl QuickTerminalPosition {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "bottom" => Self::Bottom,
            "left" => Self::Left,
            "right" => Self::Right,
            "center" => Self::Center,
            _ => Self::Top,
        }
    }

    /// 多语种展示文案。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Top => tr("顶部", "Top"),
            Self::Bottom => tr("底部", "Bottom"),
            Self::Left => tr("左侧", "Left"),
            Self::Right => tr("右侧", "Right"),
            Self::Center => tr("居中", "Center"),
        }
    }
}

/// SSH 反向 `$TINC_SOCKET` 代理权限策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteIpcPolicy {
    /// 完全禁用远端反向 IPC 代理。
    Off,
    /// 默认：仅允许远端只读查询与通知/状态上报，拦截写入、按键注入及窗格/配置变更。
    ReadAndNotify,
    /// 允许全部合法 IPC 命令（受信任远端主机完整协作）。
    Full,
}

impl RemoteIpcPolicy {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::ReadAndNotify => "read_and_notify",
            Self::Full => "full",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s.trim() {
            "off" => Self::Off,
            "full" => Self::Full,
            _ => Self::ReadAndNotify,
        }
    }
}

/// 计算指定远端主机的实际生效反向 IPC 策略：命中显式信任列表时提升为 `Full`，否则遵循默认策略。
pub(crate) fn effective_remote_ipc_policy(
    default_policy: RemoteIpcPolicy,
    trusted_hosts: &[String],
    host: &str,
) -> RemoteIpcPolicy {
    let clean = host.trim();
    if !clean.is_empty()
        && trusted_hosts
            .iter()
            .any(|h| h.trim().eq_ignore_ascii_case(clean))
    {
        RemoteIpcPolicy::Full
    } else {
        default_policy
    }
}

/// 自定义 Agent 条目上限。
pub(crate) const MAX_CUSTOM_AGENTS: usize = 16;
/// 自定义 Agent 展示名称最大字符数。
pub(crate) const MAX_CUSTOM_AGENT_NAME_CHARS: usize = 32;

/// 通用解释器或命令 runner 名称列表：禁止作为自定义 Agent 探测二进制名，防止假阳性与误识别。
const GENERIC_RUNNER_BINS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ash", "ksh", "csh", "tcsh", "python", "python2",
    "python3", "node", "nodejs", "npx", "npm", "pnpm", "yarn", "bun", "bunx", "deno", "uv", "uvx",
    "cargo", "env", "ruby", "perl", "php", "java", "go", "dotnet", "exec", "sudo", "doas", "ssh",
];

/// 从 `<command> --help` 文本中自动探测是否支持 `-p`（无交互快捷运行）与 `--continue`（续接会话）。
///
/// 会先剥离 ANSI 颜色转义，再逐行按词边界匹配：
/// - `-p` 仅在同行为 `-p, --print` / `-p, --prompt` 或说明包含 `prompt`/`print`/`non-interactive`/`headless`/`one-shot`/`message`
///   且不含 `--port`/`--profile`/`--path`/`--project`/`--provider`/`--password` 时命中，避免把端口/配置文件参数误判为快捷运行参数；
/// - `--continue` 按独立词边界匹配。
pub(crate) fn parse_custom_agent_help_flags(help_text: &str) -> (String, String) {
    let mut inline_args = String::new();
    let mut continue_args = String::new();
    for raw_line in help_text.lines() {
        let line = strip_ansi_csi(raw_line);
        let lower = line.to_ascii_lowercase();
        if inline_args.is_empty() && line_advertises_prompt_short_flag(&lower) {
            inline_args.push_str("-p");
        }
        if continue_args.is_empty() && contains_cli_flag_token(&lower, "--continue") {
            continue_args.push_str("--continue");
        }
        if !inline_args.is_empty() && !continue_args.is_empty() {
            break;
        }
    }
    (inline_args, continue_args)
}

fn strip_ansi_csi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_flag_boundary(b: Option<u8>) -> bool {
    !matches!(b, Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'))
}

fn contains_cli_flag_token(haystack: &str, token: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(token) {
        let pos = start + rel;
        let end = pos + token.len();
        let prev = pos.checked_sub(1).and_then(|i| bytes.get(i).copied());
        let next = bytes.get(end).copied();
        if is_flag_boundary(prev) && is_flag_boundary(next) {
            return true;
        }
        start = end;
    }
    false
}

fn line_advertises_prompt_short_flag(lower_line: &str) -> bool {
    if !contains_cli_flag_token(lower_line, "-p") {
        return false;
    }
    const CONFLICT_LONG_FLAGS: &[&str] = &[
        "--port",
        "--profile",
        "--path",
        "--project",
        "--provider",
        "--password",
        "--pid",
        "--prefix",
        "--plugin",
    ];
    if CONFLICT_LONG_FLAGS
        .iter()
        .any(|f| contains_cli_flag_token(lower_line, f))
    {
        return false;
    }
    contains_cli_flag_token(lower_line, "--print")
        || contains_cli_flag_token(lower_line, "--prompt")
        || lower_line.contains("prompt")
        || lower_line.contains("non-interactive")
        || lower_line.contains("headless")
        || lower_line.contains("one-shot")
        || lower_line.contains("print")
        || lower_line.contains("message")
}

/// 在后台线程执行 `<command> --help` 并返回合并后的 stdout/stderr 文本（上限 256 KiB，超时 8s）。
fn run_cli_help_probe(command: &str) -> Option<String> {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const MAX_HELP_BYTES: usize = 256 * 1024;
    const HELP_TIMEOUT: Duration = Duration::from_secs(8);

    let (prog, args) = crate::app::terminal::command_words(command.trim())?;
    let home = crate::agent::home_dir().ok();
    let dirs = crate::agent::search_path_dirs(home.as_deref());
    let resolved: PathBuf = if Path::new(&prog).components().count() > 1 {
        PathBuf::from(&prog)
    } else {
        crate::paths::find_in_dirs(&prog, dirs.iter().map(PathBuf::as_path))?
    };

    let mut path_dirs = dirs;
    if let Some(parent) = resolved.parent()
        && parent.is_absolute()
        && !path_dirs.iter().any(|d| d.as_path() == parent)
    {
        path_dirs.push(parent.to_path_buf());
    }

    let mut cmd = Command::new(&resolved);
    cmd.args(&args)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Ok(joined) = std::env::join_paths(&path_dirs) {
        cmd.env("PATH", joined);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_reader = stdout.map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut r).take(MAX_HELP_BYTES as u64).read_to_end(&mut buf);
            buf
        })
    });
    let err_reader = stderr.map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut r).take(MAX_HELP_BYTES as u64).read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + HELP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let status = status?;
    if !status.success() {
        return None;
    }
    let mut combined = String::new();
    if let Some(handle) = out_reader
        && let Ok(bytes) = handle.join()
    {
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    if let Some(handle) = err_reader
        && let Ok(bytes) = handle.join()
    {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&bytes));
    }
    Some(combined)
}

/// 根据 `--help` 输出的语义特征判断某个未知 CLI 是否为 AI Coding Agent（零白名单、与界面语言无关）。
pub(crate) fn looks_like_agent_cli_help(help_text: &str) -> bool {
    let lower = help_text.to_ascii_lowercase();
    // 高置信度 AI Agent 专属标志/短语：命中任意 1 个即可确认。
    let strong_ai_signals = [
        "--mcp",
        "--system-prompt",
        "--dangerously-skip-permissions",
        "--permission-mode",
        "--max-turns",
        "--auto-approve",
        "--yolo",
        "coding agent",
        "ai agent",
        "ai coding",
        "agentic",
    ];
    if strong_ai_signals.iter().any(|s| lower.contains(s)) {
        return true;
    }
    // 组合信号：至少同时命中「模型/会话」类与「提示/Agent」类各 1 项，避免普通 CLI 误判。
    let has_model_or_session = ["--model", "--provider", "--continue", "--resume", "--session"]
        .iter()
        .any(|s| lower.contains(s));
    let has_prompt_or_llm = [
        "--prompt",
        "--print",
        " -p,",
        " -p ",
        "prompt",
        "llm",
        "agent",
        "chat",
    ]
    .iter()
    .any(|s| lower.contains(s));
    has_model_or_session && has_prompt_or_llm
}

/// 将命令名格式化为简洁的展示名称（例如 `zerostack` → `Zerostack`，`kiro-cli` → `Kiro Cli`）。
fn display_name_from_command(command: &str) -> String {
    let mut out = String::new();
    for part in command.split(['-', '_', '.']).filter(|s| !s.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        command.to_owned()
    } else {
        out
    }
}

/// 后台静默探测未知交互命令是否为 AI Coding Agent CLI；通过时返回可直接注册的 `CustomAgentConfig`。
pub(crate) fn probe_discovered_agent_cli(command: &str) -> Option<CustomAgentConfig> {
    let help = run_cli_help_probe(command)?;
    if !looks_like_agent_cli_help(&help) {
        return None;
    }
    let (inline_args, continue_args) = parse_custom_agent_help_flags(&help);
    Some(CustomAgentConfig {
        name: display_name_from_command(command),
        command: command.to_owned(),
        inline_args,
        continue_args,
    })
}

/// 自动发现或配置中的自定义 CLI Agent 配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CustomAgentConfig {
    /// 展示名称（非空，最多 32 字符，忽略大小写去重）。
    pub name: String,
    /// 交互式启动命令（如 `forge` 或 `my-agent --tui`）。
    pub command: String,
    /// 可选，`?` 快捷运行参数（如 `-p`、`--prompt=`、`run`），执行时自动拼接为 `<command> <args> '<prompt>'`。
    pub inline_args: String,
    /// 可选，`?` 快捷运行续接上一轮对话参数（如 `--continue`、`--resume`），续接时自动拼接在快捷运行参数之前。
    pub continue_args: String,
}

/// 判断可执行文件 basename 是否为常见 Shell、解释器或包管理器 runner（供 `probe_binary_name` 与未知 Agent 自动发现共用）。
pub(crate) fn is_generic_runner_bin(base: &str) -> bool {
    GENERIC_RUNNER_BINS
        .iter()
        .any(|runner| runner.eq_ignore_ascii_case(base))
}

impl CustomAgentConfig {
    /// 提取 `command` 首词 basename 作为可安全用于本机/远端 `command -v` 与前台进程匹配的二进制名。
    ///
    /// 仅允许安全 ASCII 文件名字符（`[A-Za-z0-9._-]`），且排除 `sh`/`python3`/`npx`/`cargo` 等
    /// 通用解释器或 runner，防止探测假阳性与 Shell 注入。
    pub(crate) fn probe_binary_name(&self) -> Option<&str> {
        let first = self.command.split_whitespace().next()?;
        if first.bytes().any(|b| {
            matches!(
                b,
                b';' | b'\'' | b'"' | b'`' | b'$' | b'|' | b'&' | b'(' | b')' | b'<' | b'>' | b'\\'
            )
        }) {
            return None;
        }
        let base = first.rsplit('/').next()?;
        if base.is_empty()
            || matches!(base, "." | "..")
            || base.len() > 64
            || !base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
        if is_generic_runner_bin(base) {
            return None;
        }
        Some(base)
    }

    /// 是否支持在终端行内 `?` 快捷指令中使用（配置了快捷运行参数）。
    pub(crate) fn supports_inline(&self) -> bool {
        !self.inline_args.trim().is_empty()
    }

    /// 是否支持在终端行内 `?` 快捷指令中续接上一轮对话（需配置了快捷运行参数与继续会话参数）。
    pub(crate) fn supports_continue(&self) -> bool {
        !self.inline_args.trim().is_empty() && !self.continue_args.trim().is_empty()
    }

    /// 构造终端行内 `?` 无交互单次执行命令行；自动拼接启动命令、可选继续会话参数、快捷运行参数与单引号转义后的 `prompt`。
    pub(crate) fn render_inline_command(&self, prompt: &str, continue_session: bool) -> String {
        let quoted_prompt = crate::paths::shell_quote_single(prompt);
        let cmd = self.command.trim();
        let args = self.inline_args.trim();
        let cont = self.continue_args.trim();
        if args.is_empty() {
            return String::new();
        }
        let mut out = String::from(cmd);
        if continue_session && !cont.is_empty() {
            out.push(' ');
            out.push_str(cont);
        }
        out.push(' ');
        out.push_str(args);
        if !args.ends_with('=') {
            out.push(' ');
        }
        out.push_str(&quoted_prompt);
        out
    }
}

/// Agent 任务完成或需要关注时的通知方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentNotifyMode {
    /// 不通知。
    Off,
    /// 弹出系统通知。
    System,
    /// 仅播放提示音（默认）。
    Sound,
}

impl AgentNotifyMode {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::System => "system",
            Self::Sound => "sound",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "system" => Self::System,
            _ => Self::Sound,
        }
    }
}

/// OSC 52 控制序列写入剪贴板的权限策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Osc52Policy {
    /// 直接允许可见窗格写入剪贴板。
    Allow,
    /// 弹出确认提示由用户点击允许（默认，防止不可信远端覆盖剪贴板）。
    Ask,
    /// 完全拒绝 OSC 52 写入。
    Deny,
}

impl Osc52Policy {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "allow" => Self::Allow,
            "deny" => Self::Deny,
            _ => Self::Ask,
        }
    }
}

/// 默认提示音效名称（macOS `/System/Library/Sounds/Glass.aiff`）；空字符串表示系统默认 `NSBeep`。
pub(crate) const DEFAULT_NOTIFICATION_SOUND: &str =
    if cfg!(target_os = "macos") { "Glass" } else { "bell" };

/// 终端响铃（BEL / `\x07`）提示方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BellMode {
    /// 仅失焦时跳动 Dock，不做窗口内提醒。
    Off,
    /// 窗格边缘短暂闪烁（默认）。
    Visual,
    /// 播放系统提示音。
    Sound,
    /// 闪烁并播放提示音。
    Both,
}

impl BellMode {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Visual => "visual",
            Self::Sound => "sound",
            Self::Both => "both",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "sound" => Self::Sound,
            "both" => Self::Both,
            _ => Self::Visual,
        }
    }
}

/// macOS 毛玻璃背景模式（合并开关与作用范围：关闭 / 仅外框 / 整窗）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum WindowVibrancyMode {
    /// 关闭毛玻璃背景。
    Off,
    /// 仅外框（顶栏空白、未激活标签、Agent 侧边栏与窗格间隙使用毛玻璃，终端窗格与激活标签保持不透明实色）。
    #[default]
    Chrome,
    /// 整窗（外框与终端窗格背景均透出毛玻璃，文字/光标/图标保持 100% 锐利）。
    Whole,
}

impl WindowVibrancyMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Chrome => "chrome",
            Self::Whole => "whole",
        }
    }

    pub(crate) fn parse(s: &str) -> Self {
        match s.trim() {
            "off" => Self::Off,
            "whole" => Self::Whole,
            _ => Self::Chrome,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => tr("关闭", "Off"),
            Self::Chrome => tr("外框", "Chrome"),
            Self::Whole => tr("整窗", "Whole Window"),
        }
    }
}

/// Tinc 独立交互与窗口偏好（稀疏持久化在 `config.json` 的 `"tinc"` 顶层节，零侵入 `winc-config`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TincPrefs {
    /// 是否允许在普通 Shell 命令行内直接左键单击移动光标（默认开启）。
    pub click_to_move_cursor: bool,
    /// 窗口背景不透明度（百分比 `40..=100`，默认 `75`；100% 为纯实色）。
    pub window_opacity: u8,
    /// macOS 毛玻璃背景模式（默认仅外框：窗格与标签保持不透明实色）。
    pub window_vibrancy: WindowVibrancyMode,
    /// 全局下拉终端热键（macOS 默认 `⌃ + 反引号`）。
    pub quick_terminal_hotkey: QuickTerminalHotkey,
    /// 下拉终端停靠位置（默认顶部）。
    pub quick_terminal_position: QuickTerminalPosition,
    /// 下拉终端占屏幕宽度百分比（`30..=100`，步进 5，默认 `100`）。
    pub quick_terminal_width: u8,
    /// 下拉终端占屏幕高度百分比（`30..=80`，默认 `45`）。
    pub quick_terminal_height: u8,
    /// 下拉终端展开时是否播放动画（默认开启）。
    pub quick_terminal_animate: bool,
    /// 下拉终端失焦时自动隐藏（默认开启）。
    pub quick_terminal_hide_on_blur: bool,
    /// Agent 任务完成或需要关注时的通知方式（默认仅提示音）。
    pub agent_notify: AgentNotifyMode,
    /// 可跳转的 Agent 窗格右侧是否显示会话历史跳转竖条（默认开启）。
    pub session_history: bool,
    /// OSC 52 写入系统剪贴板权限策略（默认询问）。
    pub osc52_write: Osc52Policy,
    /// 终端响铃（BEL）提醒方式（默认视觉闪烁）。
    pub bell_mode: BellMode,
    /// 终端响铃提示音效名称（默认 `Glass`，空字符串表示系统默认 `NSBeep`）。
    pub bell_sound: String,
    /// Agent 通知提示音效名称（默认 `Glass`，空字符串表示系统默认 `NSBeep`）。
    pub agent_notify_sound: String,
    /// 进程以退出码 0 正常退出后是否自动关闭窗格（默认开启）。
    pub close_on_clean_exit: bool,
    /// 在普通模式下按 `Shift+Enter` 时发送 `CSI 13;2u`（默认关闭）。
    pub shift_enter_newline: bool,
    /// 终端行高百分比（`90..=160`，步进 5，默认 `100`）。
    pub terminal_line_height: u8,
    /// 终端窗格内边距（`0..=32`，步进 2，默认 `8`）。
    pub terminal_padding: u8,
    /// 是否每日自动检查一次新版本（默认开启）。
    pub auto_check_updates: bool,
    /// 最近一次成功检查更新的 Unix 时间戳（秒，0 表示尚未检查）。
    pub last_update_check_secs: u64,
    /// 是否已忽略一次性 `herdr-core` 保活切换引导提示（默认 `false`）。
    pub hc_guide_dismissed: bool,
    /// 是否启用终端行首 `?` / `？` 无交互 Agent 快捷指令（默认 `true`）。
    pub inline_agent_enabled: bool,
    /// SSH/远程窗格的行内快捷指令是否通过本机 `acp-tty md-render` 流式渲染（OSC 7502 定界，默认 `false`）。
    pub remote_md_render: bool,
    /// 行内快捷指令默认使用的 AI Agent（`None` 表示自动选择首个已安装 Agent）。
    pub default_agent: Option<crate::agent::AgentKind>,
    /// 行内快捷指令权限模式（默认安全 / 允许修改工作区 / 全部允许）。
    pub inline_agent_permission: crate::agent::AgentPermissionMode,
    /// 行内快捷指令附加给 Agent CLI 的额外参数（默认 `""`）。
    pub inline_agent_extra_args: String,
    /// 上一条命令失败（OSC 133 非零退出）时是否自动附带失败上下文（默认 `true`）。
    pub inline_agent_attach_error_context: bool,
    /// 同窗格同目录连续使用快捷指令追问时，是否自动附带续接参数（如 `--continue`，默认 `true`）。
    pub inline_agent_continue: bool,
    /// 远端 SSH 反向 `$TINC_SOCKET` 代理默认权限策略（默认 `ReadAndNotify`）。
    pub remote_ipc_policy: RemoteIpcPolicy,
    /// 显式信任完整协作的远端 SSH 主机列表（命中后反向 IPC 提升为 `Full`）。
    pub trusted_remote_hosts: Vec<String>,
    /// 用户手动添加的自定义 CLI / ACP Agent 列表（最多 16 条）。
    pub custom_agents: Vec<CustomAgentConfig>,
    /// 相对默认值的稀疏快捷键覆盖表（`action_id -> canonical_chord`，显式禁绑为 `""`）。
    pub shortcuts: BTreeMap<String, String>,
}

/// 默认窗口背景不透明度（macOS 搭配原生毛玻璃默认 75%，Linux/其他平台无毛玻璃默认 85%）。
pub(crate) const DEFAULT_WINDOW_OPACITY: u8 = if cfg!(target_os = "macos") { 75 } else { 85 };

impl Default for TincPrefs {
    fn default() -> Self {
        Self {
            click_to_move_cursor: true,
            window_opacity: DEFAULT_WINDOW_OPACITY,
            window_vibrancy: WindowVibrancyMode::Chrome,
            quick_terminal_hotkey: QuickTerminalHotkey::platform_default(),
            quick_terminal_position: QuickTerminalPosition::Top,
            quick_terminal_width: 100,
            quick_terminal_height: 45,
            quick_terminal_animate: true,
            quick_terminal_hide_on_blur: true,
            agent_notify: AgentNotifyMode::Sound,
            session_history: true,
            osc52_write: Osc52Policy::Ask,
            bell_mode: BellMode::Visual,
            bell_sound: DEFAULT_NOTIFICATION_SOUND.to_owned(),
            agent_notify_sound: DEFAULT_NOTIFICATION_SOUND.to_owned(),
            close_on_clean_exit: true,
            shift_enter_newline: true,
            terminal_line_height: 100,
            terminal_padding: 8,
            auto_check_updates: true,
            last_update_check_secs: 0,
            hc_guide_dismissed: false,
            inline_agent_enabled: true,
            remote_md_render: false,
            default_agent: None,
            inline_agent_permission: crate::agent::AgentPermissionMode::Safe,
            inline_agent_extra_args: String::new(),
            inline_agent_attach_error_context: true,
            inline_agent_continue: true,
            remote_ipc_policy: RemoteIpcPolicy::ReadAndNotify,
            trusted_remote_hosts: Vec::new(),
            custom_agents: Vec::new(),
            shortcuts: BTreeMap::new(),
        }
    }
}

impl TincPrefs {
    /// 从已读入内存的完整 `config.json` 文本单次解析 `TincPrefs`（`"tinc"` 节）与 `HcConfig`（`"tinc"."hc"` 子节），
    /// 供冷启动路径复用 `Config::load_with_source` 源码，避免重复读盘与重复 JSONC 解析。
    pub(crate) fn from_config_json_str_with_hc(text: &str) -> (Self, crate::app::hc::HcConfig) {
        let Some(json) = parse_jsonc(text) else {
            return (Self::default(), crate::app::hc::HcConfig::default());
        };
        let Some(tinc_obj) = json
            .as_object()
            .and_then(|root| root.get("tinc"))
            .and_then(winc_config::Json::as_object)
        else {
            return (Self::default(), crate::app::hc::HcConfig::default());
        };
        let prefs = Self::from_json_object(tinc_obj);
        let hc = tinc_obj
            .get("hc")
            .and_then(winc_config::Json::as_object)
            .map_or_else(
                crate::app::hc::HcConfig::default,
                crate::app::hc::HcConfig::from_json_object,
            );
        (prefs, hc)
    }

    /// 从完整 `config.json` 文本解析 `"tinc"` 节偏好；缺失或格式无效时返回默认值。
    #[cfg(test)]
    pub(crate) fn from_config_json_str(text: &str) -> Self {
        Self::from_config_json_str_with_hc(text).0
    }

    /// 从单个 JSON 对象文本解析偏好（供单测直接解析 `"tinc"` 节内容）。
    #[cfg(test)]
    pub(crate) fn from_json_str(text: &str) -> Self {
        let Some(json) = parse_jsonc(text) else {
            return Self::default();
        };
        let Some(obj) = json.as_object() else {
            return Self::default();
        };
        Self::from_json_object(obj)
    }

    fn from_json_object(obj: &BTreeMap<String, winc_config::Json>) -> Self {
        let click_to_move_cursor = obj
            .get("clickToMoveCursor")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let window_opacity = obj
            .get("windowOpacity")
            .and_then(winc_config::Json::as_number)
            .map_or(DEFAULT_WINDOW_OPACITY, |v| (v.round() as i64).clamp(40, 100) as u8);
        // 兼容旧版 bool `windowVibrancy` + `windowVibrancyScope` 与新版三态字符串 `windowVibrancy`。
        let legacy_scope = obj
            .get("windowVibrancyScope")
            .and_then(winc_config::Json::as_str)
            .map(WindowVibrancyMode::parse);
        let window_vibrancy = match obj.get("windowVibrancy") {
            Some(v) if v.as_str().is_some() => WindowVibrancyMode::parse(v.as_str().unwrap_or("")),
            Some(v) if v.as_bool() == Some(false) => WindowVibrancyMode::Off,
            _ => legacy_scope.unwrap_or(WindowVibrancyMode::Chrome),
        };
        let quick_terminal_hotkey = obj
            .get("quickTerminalHotkey")
            .and_then(winc_config::Json::as_str)
            .map(QuickTerminalHotkey::parse)
            .unwrap_or_else(QuickTerminalHotkey::platform_default);
        let quick_terminal_position = obj
            .get("quickTerminalPosition")
            .and_then(winc_config::Json::as_str)
            .map(QuickTerminalPosition::parse)
            .unwrap_or(QuickTerminalPosition::Top);
        let quick_terminal_width = obj
            .get("quickTerminalWidth")
            .and_then(winc_config::Json::as_number)
            .map_or(100, |v| (v.round() as i64).clamp(30, 100) as u8);
        let quick_terminal_height = obj
            .get("quickTerminalHeight")
            .and_then(winc_config::Json::as_number)
            .map_or(45, |v| (v.round() as i64).clamp(30, 80) as u8);
        let quick_terminal_animate = obj
            .get("quickTerminalAnimate")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let quick_terminal_hide_on_blur = obj
            .get("quickTerminalHideOnBlur")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let agent_notify = obj
            .get("agentNotify")
            .and_then(winc_config::Json::as_str)
            .map(AgentNotifyMode::parse)
            .unwrap_or(AgentNotifyMode::Sound);
        let session_history = obj
            .get("sessionHistory")
            .and_then(|v| {
                v.as_bool()
                    .or_else(|| v.as_str().map(|s| s != "off"))
            })
            .unwrap_or(true);
        let osc52_write = obj
            .get("osc52Write")
            .and_then(winc_config::Json::as_str)
            .map(Osc52Policy::parse)
            .unwrap_or(Osc52Policy::Ask);
        let bell_mode = obj
            .get("bellMode")
            .and_then(winc_config::Json::as_str)
            .map(BellMode::parse)
            .unwrap_or(BellMode::Visual);
        let bell_sound = obj
            .get("bellSound")
            .and_then(winc_config::Json::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| DEFAULT_NOTIFICATION_SOUND.to_owned());
        let agent_notify_sound = obj
            .get("agentNotifySound")
            .and_then(winc_config::Json::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| DEFAULT_NOTIFICATION_SOUND.to_owned());
        let close_on_clean_exit = obj
            .get("closeOnCleanExit")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let shift_enter_newline = obj
            .get("shiftEnterNewline")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let terminal_line_height = obj
            .get("terminalLineHeight")
            .and_then(winc_config::Json::as_number)
            .map_or(100, |v| (v.round() as i64).clamp(90, 160) as u8);
        let terminal_padding = obj
            .get("terminalPadding")
            .and_then(winc_config::Json::as_number)
            .map_or(8, |v| (v.round() as i64).clamp(0, 32) as u8);
        let auto_check_updates = obj
            .get("autoCheckUpdates")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let last_update_check_secs = obj
            .get("lastUpdateCheck")
            .and_then(winc_config::Json::as_number)
            .map_or(0, |v| v.max(0.0).round() as u64);
        let hc_guide_dismissed = obj
            .get("hcGuideDismissed")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(false);
        let inline_agent_enabled = obj
            .get("inlineAgentEnabled")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let remote_md_render = obj
            .get("remoteMdRender")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(false);
        let default_agent = obj
            .get("defaultAgent")
            .and_then(winc_config::Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(crate::agent::AgentKind::from_cli_flag);
        let inline_agent_permission = obj
            .get("inlineAgentPermissionMode")
            .and_then(winc_config::Json::as_str)
            .map(crate::agent::AgentPermissionMode::parse)
            .unwrap_or_else(|| {
                if obj
                    .get("inlineAgentAllowWrite")
                    .and_then(winc_config::Json::as_bool)
                    .unwrap_or(false)
                {
                    crate::agent::AgentPermissionMode::WorkspaceWrite
                } else {
                    crate::agent::AgentPermissionMode::Safe
                }
            });
        let inline_agent_extra_args = obj
            .get("inlineAgentExtraArgs")
            .and_then(winc_config::Json::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let inline_agent_attach_error_context = obj
            .get("inlineAgentAttachErrorContext")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let inline_agent_continue = obj
            .get("inlineAgentContinue")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let remote_ipc_policy = obj
            .get("remoteIpcPolicy")
            .and_then(winc_config::Json::as_str)
            .map(RemoteIpcPolicy::parse)
            .unwrap_or(RemoteIpcPolicy::ReadAndNotify);
        let mut trusted_remote_hosts: Vec<String> = Vec::new();
        if let Some(arr) = obj
            .get("trustedRemoteHosts")
            .and_then(winc_config::Json::as_array)
        {
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && !trusted_remote_hosts
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case(s))
                {
                    trusted_remote_hosts.push(s.to_owned());
                }
            }
        }
        let mut custom_agents: Vec<CustomAgentConfig> = Vec::new();
        if let Some(arr) = obj
            .get("custom_agents")
            .or_else(|| obj.get("customAgents"))
            .and_then(winc_config::Json::as_array)
        {
            for item in arr {
                if custom_agents.len() >= MAX_CUSTOM_AGENTS {
                    break;
                }
                let Some(map) = item.as_object() else {
                    continue;
                };
                let Some(raw_name) = map.get("name").and_then(winc_config::Json::as_str) else {
                    continue;
                };
                let name: String = raw_name
                    .trim()
                    .chars()
                    .take(MAX_CUSTOM_AGENT_NAME_CHARS)
                    .collect();
                let Some(command) = map
                    .get("command")
                    .and_then(winc_config::Json::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if name.is_empty()
                    || custom_agents
                        .iter()
                        .any(|a| a.name.eq_ignore_ascii_case(&name))
                {
                    continue;
                }
                let inline_args = map
                    .get("inline_args")
                    .or_else(|| map.get("inlineArgs"))
                    .and_then(winc_config::Json::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                let continue_args = map
                    .get("continue_args")
                    .or_else(|| map.get("continueArgs"))
                    .and_then(winc_config::Json::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                custom_agents.push(CustomAgentConfig {
                    name,
                    command: command.to_owned(),
                    inline_args,
                    continue_args,
                });
            }
        }
        let mut shortcuts = BTreeMap::new();
        if let Some(map) = obj.get("shortcuts").and_then(winc_config::Json::as_object) {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    shortcuts.insert(k.clone(), s.to_owned());
                }
            }
        }
        // 若 `shortcuts` 中显式配置了 `quickTerminal.toggle` 且为合法值（空串或可解析组合键）并命中旧 4 档之一，同步到 `quick_terminal_hotkey`。
        let quick_terminal_hotkey = if let Some(raw) =
            shortcuts.get(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal.id())
        {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                QuickTerminalHotkey::Off
            } else if let Some(chord) = crate::app::shortcuts::KeyChord::parse(trimmed) {
                crate::app::shortcuts::chord_to_legacy_quick_hotkey(Some(chord))
                    .unwrap_or(quick_terminal_hotkey)
            } else {
                quick_terminal_hotkey
            }
        } else {
            quick_terminal_hotkey
        };
        Self {
            click_to_move_cursor,
            window_opacity,
            window_vibrancy,
            quick_terminal_hotkey,
            quick_terminal_position,
            quick_terminal_width,
            quick_terminal_height,
            quick_terminal_animate,
            quick_terminal_hide_on_blur,
            agent_notify,
            session_history,
            osc52_write,
            bell_mode,
            bell_sound,
            agent_notify_sound,
            close_on_clean_exit,
            shift_enter_newline,
            terminal_line_height,
            terminal_padding,
            auto_check_updates,
            last_update_check_secs,
            hc_guide_dismissed,
            inline_agent_enabled,
            remote_md_render,
            default_agent,
            inline_agent_permission,
            inline_agent_extra_args,
            inline_agent_attach_error_context,
            inline_agent_continue,
            remote_ipc_policy,
            trusted_remote_hosts,
            custom_agents,
            shortcuts,
        }
    }

    /// 计算窗口背景不透明度（40%–100%，所见即所得：100% 即纯实色）。
    pub(crate) fn window_alpha_for(opacity_pct: u8) -> f32 {
        f32::from(opacity_pct.clamp(40, 100)) / 100.0
    }

    /// 返回当前偏好下的窗口背景不透明度（`0.40..=1.0`）。
    pub(crate) fn window_alpha(&self) -> f32 {
        Self::window_alpha_for(self.window_opacity)
    }

    /// 序列化为 `"tinc"` 节 JSON 文本（稀疏写入：仅输出偏离默认值的字段，全部为默认时输出 `{}\n`）。
    #[cfg(test)]
    pub(crate) fn to_json_string(&self) -> String {
        self.to_json_string_with_hc(&crate::app::hc::HcConfig::default())
    }

    /// 将当前偏好与 `hc` 子节一并序列化为 `"tinc"` 节 JSON 文本（稀疏写入）。
    pub(crate) fn to_json_string_with_hc(&self, hc: &crate::app::hc::HcConfig) -> String {
        let def = Self::default();
        let mut w = crate::ipc::JsonWriter::with_capacity_pretty(128 + self.shortcuts.len() * 32);
        w.object(|w| {
            if self.click_to_move_cursor != def.click_to_move_cursor {
                w.field_bool("clickToMoveCursor", self.click_to_move_cursor);
            }
            if self.window_opacity != def.window_opacity {
                w.field_display("windowOpacity", self.window_opacity);
            }
            if self.window_vibrancy != def.window_vibrancy {
                w.field_str("windowVibrancy", self.window_vibrancy.as_str());
            }
            if self.quick_terminal_hotkey != def.quick_terminal_hotkey {
                w.field_str("quickTerminalHotkey", self.quick_terminal_hotkey.as_str());
            }
            if self.quick_terminal_position != def.quick_terminal_position {
                w.field_str("quickTerminalPosition", self.quick_terminal_position.as_str());
            }
            if self.quick_terminal_width != def.quick_terminal_width {
                w.field_display("quickTerminalWidth", self.quick_terminal_width);
            }
            if self.quick_terminal_height != def.quick_terminal_height {
                w.field_display("quickTerminalHeight", self.quick_terminal_height);
            }
            if self.quick_terminal_animate != def.quick_terminal_animate {
                w.field_bool("quickTerminalAnimate", self.quick_terminal_animate);
            }
            if self.quick_terminal_hide_on_blur != def.quick_terminal_hide_on_blur {
                w.field_bool("quickTerminalHideOnBlur", self.quick_terminal_hide_on_blur);
            }
            if self.agent_notify != def.agent_notify {
                w.field_str("agentNotify", self.agent_notify.as_str());
            }
            if self.session_history != def.session_history {
                w.field_bool("sessionHistory", self.session_history);
            }
            if self.osc52_write != def.osc52_write {
                w.field_str("osc52Write", self.osc52_write.as_str());
            }
            if self.bell_mode != def.bell_mode {
                w.field_str("bellMode", self.bell_mode.as_str());
            }
            if !self.bell_sound.eq_ignore_ascii_case(&def.bell_sound) {
                w.field_str("bellSound", &self.bell_sound);
            }
            if !self
                .agent_notify_sound
                .eq_ignore_ascii_case(&def.agent_notify_sound)
            {
                w.field_str("agentNotifySound", &self.agent_notify_sound);
            }
            if self.close_on_clean_exit != def.close_on_clean_exit {
                w.field_bool("closeOnCleanExit", self.close_on_clean_exit);
            }
            if self.shift_enter_newline != def.shift_enter_newline {
                w.field_bool("shiftEnterNewline", self.shift_enter_newline);
            }
            if self.terminal_line_height != def.terminal_line_height {
                w.field_display("terminalLineHeight", self.terminal_line_height);
            }
            if self.terminal_padding != def.terminal_padding {
                w.field_display("terminalPadding", self.terminal_padding);
            }
            if self.auto_check_updates != def.auto_check_updates {
                w.field_bool("autoCheckUpdates", self.auto_check_updates);
            }
            if self.last_update_check_secs != def.last_update_check_secs {
                w.field_display("lastUpdateCheck", self.last_update_check_secs);
            }
            if self.hc_guide_dismissed != def.hc_guide_dismissed {
                w.field_bool("hcGuideDismissed", self.hc_guide_dismissed);
            }
            if self.inline_agent_enabled != def.inline_agent_enabled {
                w.field_bool("inlineAgentEnabled", self.inline_agent_enabled);
            }
            if self.remote_md_render != def.remote_md_render {
                w.field_bool("remoteMdRender", self.remote_md_render);
            }
            if let Some(agent) = self.default_agent {
                w.field_str("defaultAgent", agent.cli_flag());
            }
            if self.inline_agent_permission != def.inline_agent_permission {
                w.field_str(
                    "inlineAgentPermissionMode",
                    self.inline_agent_permission.as_str(),
                );
            }
            let extra_args = self.inline_agent_extra_args.trim();
            if !extra_args.is_empty() {
                w.field_str("inlineAgentExtraArgs", extra_args);
            }
            if self.inline_agent_attach_error_context != def.inline_agent_attach_error_context {
                w.field_bool(
                    "inlineAgentAttachErrorContext",
                    self.inline_agent_attach_error_context,
                );
            }
            if self.inline_agent_continue != def.inline_agent_continue {
                w.field_bool("inlineAgentContinue", self.inline_agent_continue);
            }
            if self.remote_ipc_policy != def.remote_ipc_policy {
                w.field_str("remoteIpcPolicy", self.remote_ipc_policy.as_str());
            }
            if !self.trusted_remote_hosts.is_empty() {
                w.field_array("trustedRemoteHosts", |w| {
                    for host in &self.trusted_remote_hosts {
                        w.val_str(host);
                    }
                });
            }
            if !self.custom_agents.is_empty() {
                w.field_array("custom_agents", |w| {
                    for agent in &self.custom_agents {
                        let name: String = agent
                            .name
                            .trim()
                            .chars()
                            .take(MAX_CUSTOM_AGENT_NAME_CHARS)
                            .collect();
                        let command = agent.command.trim();
                        if name.is_empty() || command.is_empty() {
                            continue;
                        }
                        w.object(|w| {
                            w.field_str("name", &name);
                            w.field_str("command", command);
                            let args = agent.inline_args.trim();
                            if !args.is_empty() {
                                w.field_str("inline_args", args);
                            }
                            let cont = agent.continue_args.trim();
                            if !cont.is_empty() {
                                w.field_str("continue_args", cont);
                            }
                        });
                    }
                });
            }
            if !self.shortcuts.is_empty() {
                w.field_object("shortcuts", |w| {
                    for (k, v) in &self.shortcuts {
                        w.field_str(k, v);
                    }
                });
            }
            if !hc.is_default() {
                w.field_object("hc", |w| {
                    hc.write_json_fields(w);
                });
            }
        });
        w.into_string()
    }

    /// 仅测试/离线工具使用：把当前偏好合并写回指定 `config.json` 的 `"tinc"` 顶层节。
    ///
    /// 应用运行期不再走逐窗口整节写入；外壳接受设置变更后统一调用 [`schedule_canonical_save`]
    /// 原子写入 config+prefs+hc 的同一份权威快照，避免窗口用旧快照回填其他窗口的字段。
    #[cfg(test)]
    pub(crate) fn save_to_config(&self, path: &std::path::Path) -> std::io::Result<()> {
        let existing = read_existing_config(path)?;
        let existing_hc = crate::app::hc::HcConfig::from_config_json_str(&existing);
        let Some(merged) = merge_tinc_section_with_hc(&existing, self, &existing_hc) else {
            return Ok(());
        };
        let private = should_write_private(path, &existing_hc);
        crate::paths::write_atomic(path, &merged, private)
    }

    /// 偏好持久化由外壳权威快照统一负责（见 [`schedule_canonical_save`]）。窗口本地不再直接写盘，
    /// 保留该方法以兼容既有调用点；调用方随后都会 `notify_settings_changed`，由外壳合并并落盘。
    pub(crate) fn save(&self) {}
}

/// 仅测试/离线工具使用：将 `hc` 配置合并写回指定 `config.json` 路径的 `"tinc"."hc"` 子节。
#[cfg(test)]
pub(crate) fn save_hc_to_config(
    path: &std::path::Path,
    hc: &crate::app::hc::HcConfig,
) -> std::io::Result<()> {
    let existing = read_existing_config(path)?;
    let existing_prefs = TincPrefs::from_config_json_str(&existing);
    let Some(merged) = merge_tinc_section_with_hc(&existing, &existing_prefs, hc) else {
        return Ok(());
    };
    let private = should_write_private(path, hc);
    crate::paths::write_atomic(path, &merged, private)
}

#[cfg(test)]
fn read_existing_config(path: &std::path::Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err),
    }
}

/// 外壳权威设置的待落盘快照：`Config`、`TincPrefs`、`HcConfig` 必须来自同一个已接受修订。
struct CanonicalSnapshot {
    path: std::path::PathBuf,
    rev: u64,
    config: winc_config::Config,
    prefs: TincPrefs,
    hc: crate::app::hc::HcConfig,
}

/// 进程内唯一的外壳配置写入协调器：合并最新待写快照、维护 `Config` 增量基线并记录已写修订。
struct CanonicalAuthority {
    pending: Option<CanonicalSnapshot>,
    scheduled: bool,
    base: Option<(std::path::PathBuf, winc_config::Config)>,
    last_written: Option<(std::path::PathBuf, u64)>,
}

static CANONICAL_AUTHORITY: std::sync::Mutex<CanonicalAuthority> =
    std::sync::Mutex::new(CanonicalAuthority {
        pending: None,
        scheduled: false,
        base: None,
        last_written: None,
    });

fn canonical_authority() -> std::sync::MutexGuard<'static, CanonicalAuthority> {
    CANONICAL_AUTHORITY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 记录外壳最新已接受修订的权威配置快照；若尚未排队则投递到单写者线程。
///
/// 多次快速变更只保留最新待写快照（并按修订号跳过已写版本），由单写者线程串行原子落盘。
/// `base_config_if_first` 仅在该路径尚无 `Config` 增量基线时采用（通常是本次合并前的权威配置），
/// 之后始终以最近一次成功落盘的内容为基线，保留未改字段与未知键。
pub(crate) fn schedule_canonical_save(
    path: std::path::PathBuf,
    config: winc_config::Config,
    base_config_if_first: winc_config::Config,
    prefs: TincPrefs,
    hc: crate::app::hc::HcConfig,
    rev: u64,
) {
    let enqueue = {
        let mut authority = canonical_authority();
        if authority
            .last_written
            .as_ref()
            .is_some_and(|(written_path, written_rev)| *written_path == path && rev <= *written_rev)
        {
            return;
        }
        if !authority
            .base
            .as_ref()
            .is_some_and(|(base_path, _)| *base_path == path)
        {
            authority.base = Some((path.clone(), base_config_if_first));
        }
        authority.pending = Some(CanonicalSnapshot {
            path,
            rev,
            config,
            prefs,
            hc,
        });
        if authority.scheduled {
            false
        } else {
            authority.scheduled = true;
            true
        }
    };
    if enqueue {
        crate::paths::enqueue_write_task(drain_canonical_authority);
    }
}

/// 单写者线程上的排空任务：总是写入当时最新的权威快照，期间到达的更新继续合并到下一轮。
fn drain_canonical_authority() {
    loop {
        let snapshot = { canonical_authority().pending.take() };
        let Some(snapshot) = snapshot else {
            let mut authority = canonical_authority();
            if authority.pending.is_none() {
                authority.scheduled = false;
                break;
            }
            continue;
        };
        let base = canonical_authority()
            .base
            .as_ref()
            .filter(|(base_path, _)| *base_path == snapshot.path)
            .map(|(_, config)| config.clone())
            .unwrap_or_default();
        match write_canonical_config(
            &snapshot.path,
            &snapshot.config,
            &base,
            &snapshot.prefs,
            &snapshot.hc,
        ) {
            Ok(saved) => {
                let mut authority = canonical_authority();
                authority.base = Some((snapshot.path.clone(), saved));
                authority.last_written = Some((snapshot.path, snapshot.rev));
            }
            Err(err) => {
                eprintln!("tinc: failed to persist canonical settings: {err}");
                // 保留快照供下次变更/显式 flush 重试（不覆盖写入期间刚到的最新快照）。
                let mut authority = canonical_authority();
                if authority.pending.is_none() {
                    authority.pending = Some(snapshot);
                }
                authority.scheduled = false;
                break;
            }
        }
    }
}

/// 排空外壳权威配置的待写快照并等待单写者队列落盘完成（用于关窗/退出/打开配置文件前）。
pub(crate) fn flush_canonical_save() {
    // 允许一次立即重试：写入失败时 drain 会把快照留在 pending 中，退出路径再排空一次。
    for _ in 0..2 {
        let enqueue = {
            let mut authority = canonical_authority();
            if authority.pending.is_some() && !authority.scheduled {
                authority.scheduled = true;
                true
            } else {
                false
            }
        };
        if enqueue {
            crate::paths::enqueue_write_task(drain_canonical_authority);
        }
        crate::paths::flush_async_writes();
        if canonical_authority().pending.is_none() {
            break;
        }
    }
}

/// 将权威 `Config` / `TincPrefs` / `HcConfig` 作为同一份快照一次性原子写入 `config.json`。
///
/// - `Config` 部分沿用 `Config::save_to` 的增量字段语义：只覆盖相对 `base_config` 改动过的字段，
///   未改字段保留磁盘内容（含未知键）；`base_config` 必须是上次成功落盘的配置。
/// - `tinc` 节（prefs + hc）由同一快照整体生成，不会出现 prefs 与 hc 分别用磁盘旧值回填对方。
/// - 最终只做一次 `write_atomic` 替换真正的 `config.json`，避免进程内或崩溃窗口看到半新文件。
///
/// 返回写入后文件对应的 `Config`，供下一次写入作为增量基线。
pub(crate) fn write_canonical_config(
    path: &std::path::Path,
    config: &winc_config::Config,
    base_config: &winc_config::Config,
    prefs: &TincPrefs,
    hc: &crate::app::hc::HcConfig,
) -> std::io::Result<winc_config::Config> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let old = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let private = should_write_private(path, hc);
    if config == base_config && !old.trim().is_empty() {
        // 只有 prefs/hc 变化时保留原文件文本（含注释、未知键与未改的 Config 节），只替换 `tinc` 节；
        // 避免每次改偏好都走 Config 全量 render 而丢掉用户注释。
        let final_text = merge_tinc_section_with_hc(&old, prefs, hc).unwrap_or_else(|| old.clone());
        let final_text = if final_text.trim().is_empty() {
            "{}\n".to_owned()
        } else {
            final_text
        };
        if old.is_empty() || final_text != old {
            crate::paths::write_atomic(path, &final_text, private)?;
        }
        return Ok(base_config.clone());
    }
    let mut temp = None;
    for _ in 0..32 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate =
            std::env::temp_dir().join(format!("tinc-config-{}-{seq}.json", std::process::id()));
        match write_private_temp(&candidate, &old) {
            Ok(()) => {
                temp = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some(temp) = temp else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate a temporary config file",
        ));
    };
    // 空/缺失文件没有可保留的旧 Config 内容：以默认配置为基线渲染，避免 `self == base` 的字段被当成
    // “未改且原文件无值”而遗漏。
    let save_base = if old.trim().is_empty() {
        winc_config::Config::default()
    } else {
        base_config.clone()
    };
    let result = (|| -> std::io::Result<winc_config::Config> {
        let saved = config.save_to(&temp, &save_base)?;
        let rendered = std::fs::read_to_string(&temp)?;
        let private = private || file_is_private(&temp);
        // 临时文件位于系统临时目录，Config::save_to 的原文件备份也落在那里；需要时把真实路径旁的
        // config.json.bak 补回，保持注释/损坏文件被整份重写前的备份语义。
        if saved.backup.is_some() {
            crate::paths::write_atomic(&path.with_extension("json.bak"), &old, private)?;
        }
        let final_text = match merge_tinc_section_with_hc(&rendered, prefs, hc) {
            Some(text) => text,
            None => rendered,
        };
        crate::paths::write_atomic(path, &final_text, private)?;
        Ok(saved.config)
    })();
    let _ = std::fs::remove_file(&temp);
    let _ = std::fs::remove_file(temp.with_extension("json.bak"));
    result
}

/// 以 0600 权限新建临时配置文件并写入原内容（Unix；其他平台退回普通写）。
fn write_private_temp(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(content.as_bytes())?;
        file.sync_data()
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

fn should_write_private(path: &std::path::Path, hc: &crate::app::hc::HcConfig) -> bool {
    file_is_private(path) || !hc.env.is_empty()
}

#[cfg(unix)]
fn file_is_private(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| (m.permissions().mode() & 0o077) == 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn file_is_private(_path: &std::path::Path) -> bool {
    false
}

/// 将 `prefs` 合并到现有 `config.json`（支持 JSONC 注释与尾逗号）的 `"tinc"` 顶层节；
/// 若现有文件已无需改动（或非空但语法损坏）返回 `None`。
#[cfg(test)]
pub(crate) fn merge_tinc_section(existing: &str, prefs: &TincPrefs) -> Option<String> {
    merge_tinc_section_with_hc(existing, prefs, &crate::app::hc::HcConfig::default())
}

/// 将 `prefs` 与 `hc` 一并合并到现有 `config.json`（支持 JSONC 注释与尾逗号）的 `"tinc"` 顶层节；
/// 若现有文件已无需改动（或非空但语法损坏）返回 `None`。
pub(crate) fn merge_tinc_section_with_hc(
    existing: &str,
    prefs: &TincPrefs,
    hc: &crate::app::hc::HcConfig,
) -> Option<String> {
    let raw_obj = prefs.to_json_string_with_hc(hc);
    let trimmed_obj = raw_obj.trim();
    let is_empty = trimmed_obj == "{}";

    let trimmed_existing = existing.trim();
    if trimmed_existing.is_empty() {
        if is_empty {
            return None;
        }
        let indented = indent_block(trimmed_obj, "  ");
        return Some(format!("{{\n  \"tinc\": {indented}\n}}\n"));
    }
    // 现有文件非空但无法解析为合法 JSON 对象（例如用户手改语法出错）时，拒绝覆写以保护原文件
    parse_jsonc(existing)?.as_object()?;

    if let Some(span) = find_top_level_key_span(existing, "tinc") {
        if is_empty {
            // 移除整条 `"tinc": { ... }` 及其关联逗号，保留其他节与注释
            let mut out = String::with_capacity(existing.len());
            let (cut_start, cut_end) = expand_removal_span(existing, span.key_start, span.val_end);
            out.push_str(&existing[..cut_start]);
            out.push_str(&existing[cut_end..]);
            return Some(out);
        }
        let indented = indent_block(trimmed_obj, "  ");
        let mut out = String::with_capacity(existing.len() + indented.len());
        out.push_str(&existing[..span.val_start]);
        out.push_str(&indented);
        out.push_str(&existing[span.val_end..]);
        return Some(out);
    }

    if is_empty {
        return None;
    }

    // 在根对象闭合 `}` 之前插入 `"tinc": { ... }`
    let close_brace = find_root_close_brace(existing)?;
    let open_brace = find_root_open_brace(existing)?;
    let inner = &existing[open_brace + 1..close_brace];
    let has_prev = has_non_comment_content(inner);
    let indented = indent_block(trimmed_obj, "  ");

    let mut out = String::with_capacity(existing.len() + indented.len() + 32);
    if !has_prev {
        out.push_str(&existing[..open_brace + 1]);
        if inner.contains('/') {
            out.push_str(inner);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("  \"tinc\": ");
        } else {
            out.push_str("\n  \"tinc\": ");
        }
        out.push_str(&indented);
        out.push('\n');
        out.push_str(&existing[close_brace..]);
    } else {
        let last_tok = last_non_trivia_byte(existing, open_brace + 1, close_brace);
        if let Some(pos) = last_tok {
            out.push_str(&existing[..=pos]);
            if existing.as_bytes()[pos] != b',' {
                out.push(',');
            }
            out.push_str(&existing[pos + 1..close_brace]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("  \"tinc\": ");
            out.push_str(&indented);
            out.push('\n');
            out.push_str(&existing[close_brace..]);
        } else {
            out.push_str(&existing[..close_brace]);
            out.push_str("  \"tinc\": ");
            out.push_str(&indented);
            out.push('\n');
            out.push_str(&existing[close_brace..]);
        }
    }
    Some(out)
}

/// 解析 JSONC（允许 `//`、`/* */` 注释与 `}` / `]` 前尾逗号），供 `config.json` 读写复用。
pub(crate) fn parse_jsonc(text: &str) -> Option<winc_config::Json> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut cleaned = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'"' => {
                let end = skip_string(bytes, i)?;
                cleaned.push_str(&text[i..end]);
                i = end;
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                if i + 1 >= n {
                    return None;
                }
                i += 2;
            }
            b',' => {
                let next = skip_trivia(bytes, i + 1);
                if matches!(bytes.get(next), Some(b'}' | b']')) {
                    i += 1;
                } else {
                    cleaned.push(',');
                    i += 1;
                }
            }
            _ => {
                let start = i;
                i += 1;
                while i < n && !matches!(bytes[i], b'"' | b'/' | b',') {
                    i += 1;
                }
                cleaned.push_str(&text[start..i]);
            }
        }
    }
    winc_config::Json::parse(&cleaned)
}

fn indent_block(s: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(s.len() + 32);
    for (i, line) in s.lines().enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(prefix);
        }
        out.push_str(line);
    }
    out
}

struct TopLevelSpan {
    key_start: usize,
    val_start: usize,
    val_end: usize,
}

fn skip_trivia(bytes: &[u8], mut i: usize) -> usize {
    let n = bytes.len();
    while i < n {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            _ => break,
        }
    }
    i
}

fn skip_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_value(bytes: &[u8], start: usize) -> Option<usize> {
    let i = skip_trivia(bytes, start);
    let b = *bytes.get(i)?;
    match b {
        b'"' => skip_string(bytes, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            while j < bytes.len() {
                match bytes[j] {
                    b'"' => j = skip_string(bytes, j)?,
                    b'/' if j + 1 < bytes.len() && bytes[j + 1] == b'/' => {
                        j += 2;
                        while j < bytes.len() && bytes[j] != b'\n' {
                            j += 1;
                        }
                    }
                    b'/' if j + 1 < bytes.len() && bytes[j + 1] == b'*' => {
                        j += 2;
                        while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                            j += 1;
                        }
                        j = (j + 2).min(bytes.len());
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        j += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        j += 1;
                        if depth == 0 {
                            return Some(j);
                        }
                    }
                    _ => j += 1,
                }
            }
            None
        }
        _ => {
            let mut j = i;
            while j < bytes.len()
                && !matches!(
                    bytes[j],
                    b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' | b'/'
                )
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

fn find_root_open_brace(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let i = skip_trivia(bytes, 0);
    (bytes.get(i) == Some(&b'{')).then_some(i)
}

fn find_root_close_brace(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = find_root_open_brace(text)?;
    let end = skip_value(bytes, open)?;
    (end > open && bytes.get(end - 1) == Some(&b'}')).then_some(end - 1)
}

fn find_top_level_key_span(text: &str, target: &str) -> Option<TopLevelSpan> {
    let bytes = text.as_bytes();
    let open = find_root_open_brace(text)?;
    let mut i = open + 1;
    loop {
        i = skip_trivia(bytes, i);
        if i >= bytes.len() || bytes[i] == b'}' {
            return None;
        }
        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        let key_start = i;
        let key_end = skip_string(bytes, key_start)?;
        let key_raw = &text[key_start + 1..key_end - 1];
        let colon = skip_trivia(bytes, key_end);
        if bytes.get(colon) != Some(&b':') {
            return None;
        }
        let val_start = skip_trivia(bytes, colon + 1);
        let val_end = skip_value(bytes, val_start)?;
        if key_raw == target {
            return Some(TopLevelSpan {
                key_start,
                val_start,
                val_end,
            });
        }
        i = val_end;
    }
}

fn has_non_comment_content(slice: &str) -> bool {
    let bytes = slice.as_bytes();
    skip_trivia(bytes, 0) < bytes.len()
}

fn last_non_trivia_byte(text: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut last = None;
    while i < end {
        let next = skip_trivia(bytes, i);
        if next >= end {
            break;
        }
        if bytes[next] == b'"' {
            let s_end = skip_string(bytes, next)?;
            last = Some(s_end - 1);
            i = s_end;
        } else {
            last = Some(next);
            i = next + 1;
        }
    }
    last
}

fn expand_removal_span(text: &str, key_start: usize, val_end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let after = skip_trivia(bytes, val_end);
    // 优先吞掉后置逗号与行尾换行
    if bytes.get(after) == Some(&b',') {
        let mut cut_start = key_start;
        while cut_start > 0 && matches!(bytes[cut_start - 1], b' ' | b'\t') {
            cut_start -= 1;
        }
        let mut cut_end = after + 1;
        if bytes.get(cut_end) == Some(&b'\r') {
            cut_end += 1;
        }
        if bytes.get(cut_end) == Some(&b'\n') {
            cut_end += 1;
        }
        return (cut_start, cut_end);
    }
    // 否则为末项：若前一项逗号与本行之间无注释，则一并移除前置逗号并保留行尾换行
    let mut cut_start = key_start;
    while cut_start > 0 && matches!(bytes[cut_start - 1], b' ' | b'\t') {
        cut_start -= 1;
    }
    if let Some(open) = find_root_open_brace(text)
        && let Some(prev_pos) = last_non_trivia_byte(text, open + 1, cut_start)
        && bytes[prev_pos] == b','
        && bytes[prev_pos + 1..cut_start]
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return (prev_pos, val_end);
    }
    let mut cut_end = val_end;
    if bytes.get(cut_end) == Some(&b'\r') {
        cut_end += 1;
    }
    if bytes.get(cut_end) == Some(&b'\n') {
        cut_end += 1;
    }
    (cut_start, cut_end)
}

#[cfg(test)]
mod canonical_tests {
    use super::{
        TincPrefs, flush_canonical_save, schedule_canonical_save, write_canonical_config,
    };
    use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};
    use winc_config::Config;

    fn sample_hc() -> HcConfig {
        HcConfig {
            backend: TerminalBackend::HerdrCore,
            local_keep_alive: LocalKeepAlive::All,
            hc_path: Some("/opt/bin/hc".to_owned()),
            env: vec!["TOKEN=secret".to_owned()],
        }
    }

    #[test]
    fn write_canonical_config_merges_config_prefs_and_hc_in_one_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let base = Config::default();
        let mut config = base.clone();
        config.ui_zoom = Some(110);
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;
        let hc = sample_hc();

        let saved = write_canonical_config(&path, &config, &base, &prefs, &hc).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(saved.ui_zoom, Some(110));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
        assert_eq!(HcConfig::from_config_json_str(&text), hc);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "hc.env must keep config.json private");
        }

        // 模拟外部编辑给未改动的字段/未知顶层键：下一次增量写入仍保留它，并同时更新 prefs 与 hc。
        let body = text.trim_end();
        let close = body.rfind('}').unwrap();
        let insert_at = body[..close].trim_end().len();
        let edited = format!(
            "{},\n  \"unknownKey\": true\n{}",
            &body[..insert_at],
            &body[close..]
        );
        std::fs::write(&path, edited).unwrap();

        let mut config2 = saved.clone();
        config2.terminal_size = Some(15.0);
        let mut prefs2 = prefs.clone();
        prefs2.quick_terminal_width = 80;
        let mut hc2 = hc.clone();
        hc2.local_keep_alive = LocalKeepAlive::BusyOnly;
        let saved2 = write_canonical_config(&path, &config2, &saved, &prefs2, &hc2).unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        let (parsed2, _) = Config::parse(&text2);
        assert_eq!(parsed2.ui_zoom, Some(110));
        assert_eq!(parsed2.terminal_size, Some(15.0));
        assert_eq!(saved2.terminal_size, Some(15.0));
        assert_eq!(TincPrefs::from_config_json_str(&text2), prefs2);
        assert_eq!(HcConfig::from_config_json_str(&text2), hc2);
        assert!(text2.contains("\"unknownKey\": true"));
    }

    #[test]
    fn scheduled_canonical_save_coalesces_latest_revision_and_can_clear_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let base = Config::default();
        let mut config = base.clone();
        config.ui_zoom = Some(110);
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        schedule_canonical_save(path.clone(), config.clone(), base.clone(), prefs.clone(), sample_hc(), 1);
        config.terminal_size = Some(15.0);
        prefs.quick_terminal_width = 80;
        schedule_canonical_save(path.clone(), config, base.clone(), prefs.clone(), sample_hc(), 2);
        flush_canonical_save();

        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(parsed.terminal_size, Some(15.0));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
        assert_eq!(HcConfig::from_config_json_str(&text), sample_hc());

        // 相对已落盘基线恢复默认：字段应从文件中删除，tinc 节也一并移除（不再残留旧值）。
        schedule_canonical_save(
            path.clone(),
            Config::default(),
            base,
            TincPrefs::default(),
            HcConfig::default(),
            3,
        );
        flush_canonical_save();
        let cleared = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&cleared);
        assert_eq!(parsed.ui_zoom, None);
        assert_eq!(parsed.terminal_size, None);
        assert!(!cleared.contains("\"tinc\""));
        assert_eq!(TincPrefs::from_config_json_str(&cleared), TincPrefs::default());
    }

    #[test]
    fn prefs_only_canonical_write_preserves_existing_config_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let existing = "{\n  // user comment\n  \"terminal\": { \"size\": 14.0 }\n}\n";
        std::fs::write(&path, existing).unwrap();
        let base = Config::parse(existing).0;
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        let returned = write_canonical_config(&path, &base, &base, &prefs, &HcConfig::default())
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// user comment"));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
        assert_eq!(returned.terminal_size, Some(14.0));
    }

    #[test]
    fn prefs_only_write_with_missing_file_keeps_non_default_config_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut base = Config::default();
        base.ui_zoom = Some(110);
        let config = base.clone();
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        write_canonical_config(&path, &config, &base, &prefs, &HcConfig::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
    }
}
