//! Tinc 独立交互偏好模型与 `config.json` 根字段稀疏持久化（兼容读取旧版 `"tinc"` 子节；下拉终端、快捷键、Agent 通知、OSC 52、响铃等）。

use std::collections::BTreeMap;


mod agent_probe;
mod persist;

pub(crate) use agent_probe::*;
pub(crate) use persist::*;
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

/// 本地终端内置后台保活策略（`tinc-pty --daemon`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LocalKeepAlive {
    /// 关闭：终端随窗口或应用退出结束。
    Off,
    /// 默认仅活跃：仅保活正在运行子进程/Agent 的终端；关窗或退出时自动结束空闲 Shell 与已退出窗格。
    #[default]
    BusyOnly,
    /// 保活全部本地终端（含空闲 Shell），保留环境变量与目录并秒级恢复。
    All,
}

impl LocalKeepAlive {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::BusyOnly => "busy_only",
            Self::All => "all",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "off" => Some(Self::Off),
            "busy" | "busy_only" => Some(Self::BusyOnly),
            "all" => Some(Self::All),
            _ => None,
        }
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

/// 自动发现或配置中的自定义 CLI / ACP Agent 配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CustomAgentConfig {
    /// 展示名称（非空，最多 32 字符，忽略大小写去重）。
    pub name: String,
    /// 交互式启动命令（如 `forge` 或 `my-agent --tui`），也是行内 `?` 原生命令前缀与进程匹配来源。
    pub command: String,
    /// 可选，ACP 启动命令（如 `kiro-cli acp` 或 `qwen --acp`）；非空时交互式新建标签页经 `acp-tty --cmd` 桥接。
    pub acp_command: String,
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
    /// 校验单个可执行文件 token 的 basename 是否安全且非通用解释器/runner。
    fn safe_binary_basename(token: &str) -> Option<&str> {
        if token.bytes().any(|b| {
            matches!(
                b,
                b';' | b'\'' | b'"' | b'`' | b'$' | b'|' | b'&' | b'(' | b')' | b'<' | b'>' | b'\\'
            )
        }) {
            return None;
        }
        let base = token.rsplit('/').next()?;
        if base.is_empty()
            || matches!(base, "." | "..")
            || base.len() > 64
            || !base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            || is_generic_runner_bin(base)
        {
            return None;
        }
        Some(base)
    }

    /// 提取 `command` 首词 basename 作为可安全用于本机/远端 `command -v` 与前台进程匹配的二进制名。
    ///
    /// 仅允许安全 ASCII 文件名字符（`[A-Za-z0-9._-]`），且排除 `sh`/`python3`/`npx`/`cargo` 等
    /// 通用解释器或 runner，防止探测假阳性与 Shell 注入。
    pub(crate) fn probe_binary_name(&self) -> Option<&str> {
        let first = self.command.split_whitespace().next()?;
        Self::safe_binary_basename(first)
    }

    /// 是否配置了 ACP 启动命令（非空时新建标签页走 `acp-tty --cmd` 桥接）。
    pub(crate) fn has_acp_command(&self) -> bool {
        !self.acp_command.trim().is_empty()
    }

    /// 校验 `acp_command` 是否可安全拆词并传给 `acp-tty --cmd`（无 Shell 元字符与控制字符，首词非通用 runner）。
    pub(crate) fn is_safe_acp_command(cmd: &str) -> bool {
        let trimmed = cmd.trim();
        if trimmed.is_empty() || trimmed.len() > 160 {
            return false;
        }
        if trimmed.chars().any(char::is_control)
            || trimmed.bytes().any(|b| {
                matches!(
                    b,
                    b';' | b'\''
                        | b'"'
                        | b'`'
                        | b'$'
                        | b'|'
                        | b'&'
                        | b'('
                        | b')'
                        | b'<'
                        | b'>'
                        | b'\\'
                )
            })
        {
            return false;
        }
        let Some((prog, _)) = crate::app::terminal::command_words(trimmed) else {
            return false;
        };
        Self::safe_binary_basename(&prog).is_some()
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

/// 自动检测未知本机 Agent 的策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAutoDetectMode {
    /// 关闭自动检测。
    Off,
    /// 仅自动发现主动上报 OSC 7501 状态的未知 Agent（默认）。
    Osc7501,
    /// 除 OSC 7501 外，静默探测支持 ACP 协议的未知 CLI 并提示按 ACP 代理添加。
    AcpProxy,
}

impl AgentAutoDetectMode {
    /// 序列化键值。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Osc7501 => "osc7501",
            Self::AcpProxy => "acp",
        }
    }

    /// 从字符串反序列化。
    pub(crate) fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "acp" | "acp_proxy" | "acp-proxy" | "all" => Self::AcpProxy,
            _ => Self::Osc7501,
        }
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

/// 默认提示音效名称（macOS `/System/Library/Sounds/Tink.aiff`）；空字符串表示系统默认 `NSBeep`。
pub(crate) const DEFAULT_NOTIFICATION_SOUND: &str =
    if cfg!(target_os = "macos") { "Tink" } else { "bell" };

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

/// Tinc 独立交互与窗口偏好（稀疏持久化在 `config.json` 根对象，兼容读取旧版 `"tinc"` 子节）。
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
    /// 自动检测未知本机 Agent 的策略（关闭 / OSC 7501 / 可 ACP 代理，默认 `Osc7501`）。
    pub agent_auto_detect: AgentAutoDetectMode,
    /// 可跳转的 Agent 窗格右侧是否显示会话历史跳转竖条（默认开启）。
    pub session_history: bool,
    /// OSC 52 写入系统剪贴板权限策略（默认询问）。
    pub osc52_write: Osc52Policy,
    /// 终端响铃（BEL）提醒方式（默认视觉闪烁）。
    pub bell_mode: BellMode,
    /// 终端响铃提示音效名称（默认 `Tink`，空字符串表示系统默认 `NSBeep`）。
    pub bell_sound: String,
    /// Agent 通知提示音效名称（默认 `Tink`，空字符串表示系统默认 `NSBeep`）。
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
    /// 本地终端内置后台保活策略（`tinc-pty --daemon`，默认 `BusyOnly`）。
    pub local_keep_alive: LocalKeepAlive,
    /// 是否启用终端行首 `?` / `？` 无交互 Agent 快捷指令（默认 `true`）。
    pub inline_agent_enabled: bool,
    /// 行内快捷指令权限模式（默认安全 / 允许修改工作区 / 全部允许）。
    pub inline_agent_permission: crate::agent::AgentPermissionMode,
    /// 行内快捷指令附加给 Agent CLI 的额外参数（默认 `""`）。
    pub inline_agent_extra_args: String,
    /// 上一条命令失败（OSC 133 非零退出）时是否自动附带失败上下文（默认 `true`）。
    pub inline_agent_attach_error_context: bool,
    /// 同窗格同目录连续使用快捷指令追问时，是否自动附带续接参数（如 `--continue`，默认 `true`）。
    pub inline_agent_continue: bool,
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
            agent_auto_detect: AgentAutoDetectMode::Osc7501,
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
            local_keep_alive: LocalKeepAlive::BusyOnly,
            inline_agent_enabled: true,
            inline_agent_permission: crate::agent::AgentPermissionMode::Safe,
            inline_agent_extra_args: String::new(),
            inline_agent_attach_error_context: true,
            inline_agent_continue: true,
            custom_agents: Vec::new(),
            shortcuts: BTreeMap::new(),
        }
    }
}

/// 按 key 读取 Tinc 偏好：根对象优先，根上缺失时回退到旧版 `"tinc"` 子对象。
struct PrefSource<'a> {
    root: &'a BTreeMap<String, winc_config::Json>,
    tinc: Option<&'a BTreeMap<String, winc_config::Json>>,
}

impl<'a> PrefSource<'a> {
    fn get(&self, key: &str) -> Option<&'a winc_config::Json> {
        self.root
            .get(key)
            .or_else(|| self.tinc.and_then(|tinc| tinc.get(key)))
    }
}

impl TincPrefs {
    /// 从已读入内存的完整 `config.json` 文本单次解析 `TincPrefs`：
    /// 根对象字段优先，缺失字段回退到旧版 `"tinc"` 子节；仅在按 key 取字段时做根优先回退，
    /// 不转换/拍平整个 JSON 对象。
    pub(crate) fn from_config_json_str(text: &str) -> Self {
        let Some(json) = parse_jsonc(text) else {
            return Self::default();
        };
        let Some(root) = json.as_object() else {
            return Self::default();
        };
        Self::from_pref_source(PrefSource {
            root,
            tinc: root.get("tinc").and_then(winc_config::Json::as_object),
        })
    }

    /// 从单个扁平 JSON 对象文本解析偏好（用于根字段对象或旧版 `"tinc"` 节内容）。
    pub(crate) fn from_json_str(text: &str) -> Self {
        let Some(json) = parse_jsonc(text) else {
            return Self::default();
        };
        let Some(root) = json.as_object() else {
            return Self::default();
        };
        Self::from_pref_source(PrefSource { root, tinc: None })
    }

    fn from_pref_source(obj: PrefSource<'_>) -> Self {
        let click_to_move_cursor = obj
            .get("clickToMoveCursor")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let window_opacity = obj
            .get("windowOpacity")
            .and_then(winc_config::Json::as_number)
            .map_or(DEFAULT_WINDOW_OPACITY, |v| (v.round() as i64).clamp(40, 100) as u8);
        let window_vibrancy = obj
            .get("windowVibrancy")
            .and_then(winc_config::Json::as_str)
            .map(WindowVibrancyMode::parse)
            .unwrap_or(WindowVibrancyMode::Chrome);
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
        let agent_auto_detect = obj
            .get("agentAutoDetect")
            .and_then(winc_config::Json::as_str)
            .map(AgentAutoDetectMode::parse)
            .unwrap_or(AgentAutoDetectMode::Osc7501);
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
        let local_keep_alive = obj
            .get("localKeepAlive")
            .and_then(winc_config::Json::as_str)
            .and_then(LocalKeepAlive::parse)
            .unwrap_or(LocalKeepAlive::BusyOnly);
        let inline_agent_enabled = obj
            .get("inlineAgentEnabled")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let inline_agent_permission = obj
            .get("inlineAgentPermissionMode")
            .and_then(winc_config::Json::as_str)
            .map(crate::agent::AgentPermissionMode::parse)
            .unwrap_or(crate::agent::AgentPermissionMode::Safe);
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
        let mut custom_agents: Vec<CustomAgentConfig> = Vec::new();
        if let Some(arr) = obj
            .get("customAgents")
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
                let acp_command = map
                    .get("acpCommand")
                    .and_then(winc_config::Json::as_str)
                    .map(str::trim)
                    .filter(|s| CustomAgentConfig::is_safe_acp_command(s))
                    .map(str::to_owned)
                    .unwrap_or_default();
                let inline_args = map
                    .get("inlineArgs")
                    .and_then(winc_config::Json::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                let continue_args = map
                    .get("continueArgs")
                    .and_then(winc_config::Json::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                custom_agents.push(CustomAgentConfig {
                    name,
                    command: command.to_owned(),
                    acp_command,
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
            agent_auto_detect,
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
            local_keep_alive,
            inline_agent_enabled,
            inline_agent_permission,
            inline_agent_extra_args,
            inline_agent_attach_error_context,
            inline_agent_continue,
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

    /// 序列化为 `config.json` 根字段的稀疏 Tinc 偏好对象文本（仅输出偏离默认值的字段，全部为默认时输出 `{}\n`）。
    pub(crate) fn to_json_string(&self) -> String {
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
            if self.agent_auto_detect != def.agent_auto_detect {
                w.field_str("agentAutoDetect", self.agent_auto_detect.as_str());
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
            if self.local_keep_alive != def.local_keep_alive {
                w.field_str("localKeepAlive", self.local_keep_alive.as_str());
            }
            if self.inline_agent_enabled != def.inline_agent_enabled {
                w.field_bool("inlineAgentEnabled", self.inline_agent_enabled);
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
            if !self.custom_agents.is_empty() {
                w.field_array("customAgents", |w| {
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
                            let acp = agent.acp_command.trim();
                            if !acp.is_empty() && CustomAgentConfig::is_safe_acp_command(acp) {
                                w.field_str("acpCommand", acp);
                            }
                            let args = agent.inline_args.trim();
                            if !args.is_empty() {
                                w.field_str("inlineArgs", args);
                            }
                            let cont = agent.continue_args.trim();
                            if !cont.is_empty() {
                                w.field_str("continueArgs", cont);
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
        });
        w.into_string()
    }

    /// 仅测试/离线工具使用：把当前偏好合并写回指定 `config.json` 的根对象。
    #[cfg(test)]
    pub(crate) fn save_to_config(&self, path: &std::path::Path) -> std::io::Result<()> {
        let existing = read_existing_config(path)?;
        let Some(merged) = merge_tinc_root(&existing, self) else {
            return Ok(());
        };
        crate::paths::write_atomic(path, &merged, file_is_private(path))
    }
}

