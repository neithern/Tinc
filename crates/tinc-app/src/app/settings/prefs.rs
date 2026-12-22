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
pub(crate) const DEFAULT_NOTIFICATION_SOUND: &str = "Glass";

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
    /// 相对默认值的稀疏快捷键覆盖表（`action_id -> canonical_chord`，显式禁绑为 `""`）。
    pub shortcuts: BTreeMap<String, String>,
}

impl Default for TincPrefs {
    fn default() -> Self {
        Self {
            click_to_move_cursor: true,
            window_opacity: 75,
            window_vibrancy: WindowVibrancyMode::Chrome,
            quick_terminal_hotkey: QuickTerminalHotkey::platform_default(),
            quick_terminal_position: QuickTerminalPosition::Top,
            quick_terminal_width: 100,
            quick_terminal_height: 45,
            quick_terminal_animate: true,
            quick_terminal_hide_on_blur: true,
            agent_notify: AgentNotifyMode::Sound,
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
            shortcuts: BTreeMap::new(),
        }
    }
}

impl TincPrefs {
    /// 单次读取并解析 `config.json`，同时提取 `TincPrefs`（`"tinc"` 节）与 `HcConfig`（`"tinc"."hc"` 子节），
    /// 避免冷启动阶段重复读盘与重复 JSONC 解析。
    pub(crate) fn load_with_hc() -> (Self, crate::app::hc::HcConfig) {
        let Some(path) = crate::paths::config_path() else {
            return (Self::default(), crate::app::hc::HcConfig::default());
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (Self::default(), crate::app::hc::HcConfig::default());
        };
        let Some(json) = parse_jsonc(&text) else {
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
    pub(crate) fn from_config_json_str(text: &str) -> Self {
        let Some(json) = parse_jsonc(text) else {
            return Self::default();
        };
        let Some(tinc_obj) = json
            .as_object()
            .and_then(|root| root.get("tinc"))
            .and_then(winc_config::Json::as_object)
        else {
            return Self::default();
        };
        Self::from_json_object(tinc_obj)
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
            .map_or(75, |v| (v.round() as i64).clamp(40, 100) as u8);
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

    /// 同步将当前偏好合并写回指定 `config.json` 路径的 `"tinc"` 顶层节（保留 `"hc"` 子节、其他节、注释与私有权限）。
    pub(crate) fn save_to_config(&self, path: &std::path::Path) -> std::io::Result<()> {
        let existing = read_existing_config(path)?;
        let existing_hc = crate::app::hc::HcConfig::from_config_json_str(&existing);
        let Some(merged) = merge_tinc_section_with_hc(&existing, self, &existing_hc) else {
            return Ok(());
        };
        let private = should_write_private(path, &existing_hc);
        crate::paths::write_atomic(path, &merged, private)
    }

    /// 将当前偏好异步合并写回 `config.json` 的 `"tinc"` 节（与 `Config::save_to` 共用同一后台单写者队列，零竞态）。
    pub(crate) fn save(&self) {
        let Some(path) = crate::paths::config_path() else {
            return;
        };
        let prefs = self.clone();
        crate::paths::enqueue_write_task(move || {
            let _ = prefs.save_to_config(&path);
        });
    }
}

/// 同步将 `hc` 配置合并写回指定 `config.json` 路径的 `"tinc"."hc"` 子节（保留 `TincPrefs`、其他节、注释与私有权限）。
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

fn read_existing_config(path: &std::path::Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err),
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

