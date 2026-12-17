//! Tinc 独立交互偏好模型与 `prefs.json` 持久化（下拉终端热键/位置、Agent 通知、OSC 52、响铃等）。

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

/// Tinc 独立交互与窗口偏好（持久化在 `prefs.json`，不侵入 `winc-config`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TincPrefs {
    /// 是否允许在普通 Shell 命令行内直接左键单击移动光标（默认开启）。
    pub click_to_move_cursor: bool,
    /// 窗口背景不透明度（百分比 `40..=100`，默认 `75`）。
    pub window_opacity: u8,
    /// 是否启用 macOS 毛玻璃背景（默认开启）。
    pub window_vibrancy: bool,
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
    /// 相对默认值的稀疏快捷键覆盖表（`action_id -> canonical_chord`，显式禁绑为 `""`）。
    pub shortcuts: BTreeMap<String, String>,
}

impl Default for TincPrefs {
    fn default() -> Self {
        Self {
            click_to_move_cursor: true,
            window_opacity: 75,
            window_vibrancy: true,
            quick_terminal_hotkey: QuickTerminalHotkey::platform_default(),
            quick_terminal_position: QuickTerminalPosition::Top,
            quick_terminal_width: 100,
            quick_terminal_height: 45,
            quick_terminal_animate: true,
            quick_terminal_hide_on_blur: true,
            agent_notify: AgentNotifyMode::Sound,
            osc52_write: Osc52Policy::Ask,
            bell_mode: BellMode::Visual,
            close_on_clean_exit: true,
            shift_enter_newline: false,
            terminal_line_height: 100,
            terminal_padding: 8,
            auto_check_updates: true,
            last_update_check_secs: 0,
            hc_guide_dismissed: false,
            shortcuts: BTreeMap::new(),
        }
    }
}

impl TincPrefs {
    /// 从 `prefs.json` 加载偏好；文件不存在或格式损坏时返回默认值。
    pub(crate) fn load() -> Self {
        let Some(path) = crate::paths::prefs_path() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::from_json_str(&text)
    }

    /// 从 JSON 文本解析偏好；格式无效时返回默认值。
    pub(crate) fn from_json_str(text: &str) -> Self {
        let Some(json) = winc_config::Json::parse(text) else {
            return Self::default();
        };
        let Some(obj) = json.as_object() else {
            return Self::default();
        };
        let click_to_move_cursor = obj
            .get("clickToMoveCursor")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let window_opacity = obj
            .get("windowOpacity")
            .and_then(winc_config::Json::as_number)
            .map_or(75, |v| (v.round() as i64).clamp(40, 100) as u8);
        let window_vibrancy = obj
            .get("windowVibrancy")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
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
        let close_on_clean_exit = obj
            .get("closeOnCleanExit")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(true);
        let shift_enter_newline = obj
            .get("shiftEnterNewline")
            .and_then(winc_config::Json::as_bool)
            .unwrap_or(false);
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
            close_on_clean_exit,
            shift_enter_newline,
            terminal_line_height,
            terminal_padding,
            auto_check_updates,
            last_update_check_secs,
            hc_guide_dismissed,
            shortcuts,
        }
    }

    /// 序列化为 `prefs.json` 文本（使用零中间分配流式 `JsonWriter`，`shortcuts` 仅在非空时输出）。
    pub(crate) fn to_json_string(&self) -> String {
        let mut w = crate::ipc::JsonWriter::with_capacity_pretty(512 + self.shortcuts.len() * 32);
        w.object(|w| {
            w.field_bool("clickToMoveCursor", self.click_to_move_cursor);
            w.field_display("windowOpacity", self.window_opacity);
            w.field_bool("windowVibrancy", self.window_vibrancy);
            w.field_str("quickTerminalHotkey", self.quick_terminal_hotkey.as_str());
            w.field_str("quickTerminalPosition", self.quick_terminal_position.as_str());
            w.field_display("quickTerminalWidth", self.quick_terminal_width);
            w.field_display("quickTerminalHeight", self.quick_terminal_height);
            w.field_bool("quickTerminalAnimate", self.quick_terminal_animate);
            w.field_bool("quickTerminalHideOnBlur", self.quick_terminal_hide_on_blur);
            w.field_str("agentNotify", self.agent_notify.as_str());
            w.field_str("osc52Write", self.osc52_write.as_str());
            w.field_str("bellMode", self.bell_mode.as_str());
            w.field_bool("closeOnCleanExit", self.close_on_clean_exit);
            w.field_bool("shiftEnterNewline", self.shift_enter_newline);
            w.field_display("terminalLineHeight", self.terminal_line_height);
            w.field_display("terminalPadding", self.terminal_padding);
            w.field_bool("autoCheckUpdates", self.auto_check_updates);
            w.field_display("lastUpdateCheck", self.last_update_check_secs);
            w.field_bool("hcGuideDismissed", self.hc_guide_dismissed);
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

    /// 将当前偏好异步写回 `prefs.json`（由后台单写者线程合并落盘）。
    pub(crate) fn save(&self) {
        let Some(path) = crate::paths::prefs_path() else {
            return;
        };
        crate::paths::enqueue_write_atomic(path, self.to_json_string(), false);
    }
}

