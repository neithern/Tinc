//! Tinc 设置浮层状态与动作（镜像 `winc-app/src/app/settings` 逻辑，只保留终端必要设置项）。
//!
//! 视图绘制位于 `crate::view::settings`；改动即时生效并增量写回 Tinc 独立的 `config.json`。

#[cfg(target_os = "macos")]
use std::borrow::Cow;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpui_render::Rect;
use winc_config::{Config, CursorStyle, OptionAsMeta, TerminalRightClick, ThemeChoice};
use winc_i18n::{Locale, LocaleChoice, t};

use crate::i18n::tr;

use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};
use crate::app::terminal::ShellChoice;
#[cfg(target_os = "macos")]
use crate::app::terminal::command_words;
use crate::field::TextField;
#[cfg(target_os = "macos")]
use crate::menu::{MenuCommand, PopupEntry};
use crate::theme::{CODE_FONT, Themes, UI_FONT};


/// 界面缩放档位（百分比）。
pub(crate) const ZOOM_STEPS: [u16; 9] = [70, 80, 90, 100, 110, 125, 150, 175, 200];

/// Tinc 界面与终端的默认字重。
pub(crate) const DEFAULT_FONT_WEIGHT: u16 = 450;

/// 界面字重步进值（可调范围为 `Config::FONT_WEIGHT_RANGE`）。
pub(crate) const FONT_WEIGHT_STEP: u16 = 50;

/// 界面字体菜单中直接列出的常用界面字体（与 Winc `COMMON_UI_FONTS` 一致）。
#[cfg(target_os = "macos")]
const COMMON_UI_FONTS: &[&str] = &[
    "Cantarell",
    "DejaVu Sans",
    "Helvetica Neue",
    "Hiragino Sans GB",
    "Inter",
    "Microsoft YaHei",
    "Noto Sans",
    "Noto Sans SC",
    "PingFang SC",
    "Roboto",
    "SF Pro",
    "Segoe UI",
    "Source Han Sans SC",
    "Ubuntu",
];

/// 终端字体菜单中直接列出的常用等宽字体（与 Winc `COMMON_FONTS` 一致）。
#[cfg(target_os = "macos")]
const COMMON_MONO_FONTS: &[&str] = &[
    "Cascadia Code",
    "Cascadia Mono",
    "Consolas",
    "Courier New",
    "DejaVu Sans Mono",
    "Fira Code",
    "Hack",
    "IBM Plex Mono",
    "Iosevka",
    "JetBrains Mono",
    "Liberation Mono",
    "Menlo",
    "Monaco",
    "Roboto Mono",
    "SF Mono",
    "Source Code Pro",
    "Ubuntu Mono",
];

/// 设置页分类（全平台 7 页）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// 外观、字体排版与配色主题。
    Appearance,
    /// Shell、启动目录、显示缓冲、会话生命周期与下拉终端（macOS）。
    Terminal,
    /// 键盘输入、鼠标触控、剪贴板与提示。
    Interaction,
    /// 终端行内 Agent 快捷指令、通知与 AI Agent 集成。
    Agent,
    /// Shell 集成、`herdr-core` 后端与 macOS 系统集成。
    Integration,
    /// 常用快捷键一览。
    Shortcuts,
    /// 版本与关于信息。
    About,
}

impl Page {
    /// 全部设置分类页（按左侧栏顺序）。
    pub(crate) const ALL: &'static [Page] = &[
        Page::Appearance,
        Page::Terminal,
        Page::Interaction,
        Page::Agent,
        Page::Integration,
        Page::Shortcuts,
        Page::About,
    ];

    /// 页面标题。
    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Appearance => tr("外观", "Appearance"),
            Page::Terminal => tr("终端", "Terminal"),
            Page::Interaction => tr("交互", "Interaction"),
            Page::Agent => "Agent",
            Page::Integration => tr("集成", "Integration"),
            Page::Shortcuts => tr("快捷键", "Shortcuts"),
            Page::About => tr("关于", "About"),
        }
    }

    /// 返回当前设置页的声明式分组结构（零分配静态表）。
    pub(crate) fn sections(self) -> &'static [SettingSection] {
        self.sections_for_platform(cfg!(target_os = "macos"))
    }

    /// 返回指定平台下某一设置页的声明式分组结构（零堆分配）。
    pub(crate) const fn sections_for_platform(self, is_macos: bool) -> &'static [SettingSection] {
        use SettingKey as K;

        const UI_ITEMS_MAC: &[SettingKey] = &[
            K::Language,
            K::Zoom,
            K::WindowOpacity,
            K::WindowVibrancy,
        ];
        const UI_ITEMS_OTHER: &[SettingKey] = &[K::Language, K::Zoom, K::WindowOpacity];

        const APPEARANCE_SECTIONS_MAC: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("界面", "Interface"),
                items: UI_ITEMS_MAC,
            },
            SettingSection {
                title: SectionTitle::Tr("主题", "Theme"),
                items: &[K::ThemeMode],
            },
            SettingSection {
                title: SectionTitle::Tr("界面字体", "UI Font"),
                items: &[K::UiFont, K::UiSize, K::UiFontWeight],
            },
            SettingSection {
                title: SectionTitle::Tr("终端字体与排版", "Terminal Typography"),
                items: &[
                    K::TermFont,
                    K::TermSize,
                    K::TermFontWeight,
                    K::TermLineHeight,
                    K::TermPadding,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("光标与色彩", "Cursor & Colors"),
                items: &[
                    K::CursorStyle,
                    K::CursorBlinking,
                    K::Contrast,
                    K::BoldBright,
                ],
            },
        ];
        const APPEARANCE_SECTIONS_OTHER: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("界面", "Interface"),
                items: UI_ITEMS_OTHER,
            },
            SettingSection {
                title: SectionTitle::Tr("主题", "Theme"),
                items: &[K::ThemeMode],
            },
            SettingSection {
                title: SectionTitle::Tr("界面字体", "UI Font"),
                items: &[K::UiFont, K::UiSize, K::UiFontWeight],
            },
            SettingSection {
                title: SectionTitle::Tr("终端字体与排版", "Terminal Typography"),
                items: &[
                    K::TermFont,
                    K::TermSize,
                    K::TermFontWeight,
                    K::TermLineHeight,
                    K::TermPadding,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("光标与色彩", "Cursor & Colors"),
                items: &[
                    K::CursorStyle,
                    K::CursorBlinking,
                    K::Contrast,
                    K::BoldBright,
                ],
            },
        ];

        const TERMINAL_SHELL_SECTION: SettingSection = SettingSection {
            title: SectionTitle::Tr("Shell 与启动", "Shell & Startup"),
            items: &[K::DefaultShell, K::StartFolder],
        };
        const TERMINAL_SESSION_SECTION: SettingSection = SettingSection {
            title: SectionTitle::Tr("会话与缓冲", "Session & Buffer"),
            items: &[
                K::Scrollback,
                K::RestoreSession,
                K::RestoreOutput,
                K::ConfirmClose,
                K::CloseOnCleanExit,
            ],
        };
        const TERMINAL_SECTIONS_MAC: &[SettingSection] = &[
            TERMINAL_SHELL_SECTION,
            TERMINAL_SESSION_SECTION,
            SettingSection {
                title: SectionTitle::Tr("下拉终端", "Quick Terminal"),
                items: &[
                    K::QuickTerminalHideOnBlur,
                    K::QuickTerminalPosition,
                    K::QuickTerminalWidth,
                    K::QuickTerminalHeight,
                    K::QuickTerminalAnimate,
                ],
            },
        ];
        const TERMINAL_SECTIONS_OTHER: &[SettingSection] = &[
            TERMINAL_SHELL_SECTION,
            TERMINAL_SESSION_SECTION,
        ];

        const INTERACTION_SECTIONS_MAC: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("键盘输入", "Keyboard Input"),
                items: &[K::OptionAsMeta, K::ShiftEnterNewline],
            },
            SettingSection {
                title: SectionTitle::Tr("鼠标与触控", "Mouse & Trackpad"),
                items: &[K::RightClick, K::ClickToMoveCursor, K::WheelZoom],
            },
            SettingSection {
                title: SectionTitle::Tr("剪贴板与提示", "Clipboard & Alerts"),
                items: &[K::CopyOnSelect, K::Osc52Write, K::BellMode, K::BellSound],
            },
        ];
        const INTERACTION_SECTIONS_OTHER: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("键盘输入", "Keyboard Input"),
                items: &[K::ShiftEnterNewline],
            },
            SettingSection {
                title: SectionTitle::Tr("鼠标与触控", "Mouse & Trackpad"),
                items: &[K::RightClick, K::ClickToMoveCursor, K::WheelZoom],
            },
            SettingSection {
                title: SectionTitle::Tr("剪贴板与提示", "Clipboard & Alerts"),
                items: &[K::CopyOnSelect, K::Osc52Write, K::BellMode],
            },
        ];

        const AGENT_SECTIONS_MAC: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("快捷指令", "Inline Commands"),
                items: &[
                    K::InlineAgentEnabled,
                    K::DefaultAgent,
                    K::InlineAgentPermissionMode,
                    K::InlineAgentExtraArgs,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("上下文与通知", "Context & Notifications"),
                items: &[
                    K::InlineAgentContinue,
                    K::InlineAgentAttachErrorContext,
                    K::AgentNotify,
                    K::AgentNotifySound,
                ],
            },
        ];
        const AGENT_SECTIONS_OTHER: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("快捷指令", "Inline Commands"),
                items: &[
                    K::InlineAgentEnabled,
                    K::DefaultAgent,
                    K::InlineAgentPermissionMode,
                    K::InlineAgentExtraArgs,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("上下文与通知", "Context & Notifications"),
                items: &[
                    K::InlineAgentContinue,
                    K::InlineAgentAttachErrorContext,
                    K::AgentNotify,
                ],
            },
        ];

        const INTEGRATION_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Literal("Shell"),
                items: &[K::Prompt, K::ShellIntegration],
            },
            SettingSection {
                title: SectionTitle::Tr("会话保活", "Session Keep-Alive"),
                items: &[K::LocalKeepAlive],
            },
            SettingSection {
                title: SectionTitle::Tr("跨端与远程", "Cross-Device & Remote"),
                items: &[K::TerminalBackend, K::HcPath],
            },
            SettingSection {
                title: SectionTitle::Tr("MCP 与远程", "MCP & Remote"),
                items: &[K::RemoteMdRender],
            },
        ];

        match self {
            Page::Appearance => {
                if is_macos {
                    APPEARANCE_SECTIONS_MAC
                } else {
                    APPEARANCE_SECTIONS_OTHER
                }
            }
            Page::Terminal => {
                if is_macos {
                    TERMINAL_SECTIONS_MAC
                } else {
                    TERMINAL_SECTIONS_OTHER
                }
            }
            Page::Interaction => {
                if is_macos {
                    INTERACTION_SECTIONS_MAC
                } else {
                    INTERACTION_SECTIONS_OTHER
                }
            }
            Page::Agent => {
                if is_macos {
                    AGENT_SECTIONS_MAC
                } else {
                    AGENT_SECTIONS_OTHER
                }
            }
            Page::Integration => INTEGRATION_SECTIONS,
            Page::Shortcuts | Page::About => &[],
        }
    }
}

/// 设置分组标题描述符（延迟到绘制期按当前语言解析，实现 `Page::sections` 零堆分配）。
#[derive(Debug, Clone, Copy)]
pub(crate) enum SectionTitle {
    Tr(&'static str, &'static str),
    Literal(&'static str),
}

impl SectionTitle {
    pub(crate) fn get(self) -> &'static str {
        match self {
            Self::Tr(zh, en) => tr(zh, en),
            Self::Literal(s) => s,
        }
    }
}

/// 设置页内的一组设置项（标题 + 组内按顺序排列的设置项）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct SettingSection {
    /// 分组标题。
    pub title: SectionTitle,
    /// 组内设置项列表。
    pub items: &'static [SettingKey],
}

/// 单个设置项的声明式元数据（分组页面、搜索过滤、标题/说明与重置按钮的单一数据源）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct SettingSpec {
    /// 所属设置页。
    pub page: Page,
    /// 显示名称。
    pub title: &'static str,
    /// 可选的下方一行说明文字。
    pub desc: Option<&'static str>,
    /// 搜索匹配关键词（中英文同义词）。
    pub keywords: &'static str,
}

/// 可恢复默认值的设置项标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingKey {
    /// 界面语言。
    Language,
    /// 外观颜色模式。
    ThemeMode,
    /// 界面缩放。
    Zoom,
    /// 界面字体。
    UiFont,
    /// 界面字号。
    UiSize,
    /// 界面字重。
    UiFontWeight,
    /// 终端字体。
    TermFont,
    /// 终端字号。
    TermSize,
    /// 终端字重。
    TermFontWeight,
    /// 终端光标形状。
    CursorStyle,
    /// 终端光标闪烁。
    CursorBlinking,
    /// 终端行高比例（90%–160%）。
    TermLineHeight,
    /// 终端窗格内边距（0–32 px）。
    TermPadding,
    /// 回滚缓冲行数。
    Scrollback,
    /// 最低对比度保护。
    Contrast,
    /// 默认 Shell。
    DefaultShell,
    /// 终端启动目录。
    StartFolder,
    /// Option 键作为 Meta 键。
    OptionAsMeta,
    /// 在普通模式下将 `Shift+Enter` 编码为 `CSI 13;2u`。
    ShiftEnterNewline,
    /// 终端右键单击行为。
    RightClick,
    /// 选中即复制。
    CopyOnSelect,
    /// 在命令行内直接单击移动光标。
    ClickToMoveCursor,
    /// 按住 ⌘/Ctrl 滚轮缩放终端字号。
    WheelZoom,
    /// 粗体显示为亮色。
    BoldBright,
    /// Shell 集成。
    ShellIntegration,
    /// 内置提示符样式。
    Prompt,
    /// 启动时恢复上次的终端会话。
    RestoreSession,
    /// 恢复终端上次输出。
    RestoreOutput,
    /// 关闭忙碌终端前确认。
    ConfirmClose,
    /// 命令正常退出（退出码 0）后自动关闭窗格。
    CloseOnCleanExit,
    /// OSC 52 控制序列写入剪贴板的权限策略。
    Osc52Write,
    /// 终端响铃（BEL）提醒方式。
    BellMode,
    /// 终端响铃提示音效。
    BellSound,
    /// Agent 通知提示音效。
    AgentNotifySound,
    /// 本地终端内置后台保活策略（关闭 / 仅活跃 / 全部）。
    LocalKeepAlive,
    /// 是否默认使用 `herdr-core` 作为新建终端后端。
    TerminalBackend,
    /// 自定义 `hc`（`herdr-core`）可执行文件路径。
    HcPath,
    /// 窗口背景不透明度（40%–100%）。
    WindowOpacity,
    /// macOS 毛玻璃背景模式（关闭 / 仅外框 / 整窗）。
    WindowVibrancy,
    /// 下拉终端停靠位置（顶部 / 底部 / 左侧 / 右侧 / 居中）。
    QuickTerminalPosition,
    /// 下拉终端占屏幕宽度比例（30%–100%）。
    QuickTerminalWidth,
    /// 下拉终端占屏幕高度比例（30%–80%）。
    QuickTerminalHeight,
    /// 下拉终端展开/收起过渡动画。
    QuickTerminalAnimate,
    /// 下拉终端失焦时自动隐藏。
    QuickTerminalHideOnBlur,
    /// 启用终端 `!` / `！` 行内 Agent 快捷指令。
    InlineAgentEnabled,
    RemoteMdRender,
    /// 行内快捷指令默认使用的 AI Agent。
    DefaultAgent,
    /// 行内快捷指令权限模式（默认安全 / 允许修改工作区 / 全部允许）。
    InlineAgentPermissionMode,
    /// 行内快捷指令附加给 Agent CLI 的额外参数。
    InlineAgentExtraArgs,
    /// 自动附带上一条失败命令上下文（OSC 133）。
    InlineAgentAttachErrorContext,
    /// 同窗格同目录连续追问时自动续接对话。
    InlineAgentContinue,
    /// Agent 任务完成或需要关注时的通知方式。
    AgentNotify,
}

/// 全部可搜索与可配置的设置项列表（按展示顺序排列）。
pub(crate) const ALL_SETTINGS: [SettingKey; 52] = [
    SettingKey::Language,
    SettingKey::ThemeMode,
    SettingKey::Zoom,
    SettingKey::WindowOpacity,
    SettingKey::WindowVibrancy,
    SettingKey::UiFont,
    SettingKey::UiSize,
    SettingKey::UiFontWeight,
    SettingKey::DefaultShell,
    SettingKey::StartFolder,
    SettingKey::Prompt,
    SettingKey::ShellIntegration,
    SettingKey::LocalKeepAlive,
    SettingKey::TerminalBackend,
    SettingKey::HcPath,
    SettingKey::TermFont,
    SettingKey::TermSize,
    SettingKey::TermFontWeight,
    SettingKey::CursorStyle,
    SettingKey::CursorBlinking,
    SettingKey::TermLineHeight,
    SettingKey::TermPadding,
    SettingKey::Scrollback,
    SettingKey::Contrast,
    SettingKey::BoldBright,
    SettingKey::OptionAsMeta,
    SettingKey::ShiftEnterNewline,
    SettingKey::RightClick,
    SettingKey::CopyOnSelect,
    SettingKey::ClickToMoveCursor,
    SettingKey::WheelZoom,
    SettingKey::RestoreSession,
    SettingKey::RestoreOutput,
    SettingKey::ConfirmClose,
    SettingKey::CloseOnCleanExit,
    SettingKey::Osc52Write,
    SettingKey::BellMode,
    SettingKey::BellSound,
    SettingKey::AgentNotifySound,
    SettingKey::QuickTerminalPosition,
    SettingKey::QuickTerminalWidth,
    SettingKey::QuickTerminalHeight,
    SettingKey::QuickTerminalAnimate,
    SettingKey::QuickTerminalHideOnBlur,
    SettingKey::InlineAgentEnabled,
    SettingKey::RemoteMdRender,
    SettingKey::DefaultAgent,
    SettingKey::InlineAgentPermissionMode,
    SettingKey::InlineAgentExtraArgs,
    SettingKey::InlineAgentContinue,
    SettingKey::InlineAgentAttachErrorContext,
    SettingKey::AgentNotify,
];

impl SettingKey {
    /// 当前设置项在当前运行平台是否可用。
    pub(crate) fn is_available(self) -> bool {
        self.is_available_on(cfg!(target_os = "macos"))
    }

    /// 当前设置项在指定平台（`is_macos`）是否可用。
    pub(crate) const fn is_available_on(self, is_macos: bool) -> bool {
        if is_macos {
            true
        } else {
            !matches!(
                self,
                Self::WindowVibrancy
                    | Self::OptionAsMeta
                    | Self::BellSound
                    | Self::AgentNotifySound
                    | Self::QuickTerminalPosition
                    | Self::QuickTerminalWidth
                    | Self::QuickTerminalHeight
                    | Self::QuickTerminalAnimate
                    | Self::QuickTerminalHideOnBlur
            )
        }
    }

    /// 返回设置项的声明式元数据（标题、说明与搜索关键词对齐 Winc `b3fcb30`）。
    pub(crate) fn spec(self) -> SettingSpec {
        let (page, title, desc, keywords) = match self {
            SettingKey::Language => (
                Page::Appearance,
                tr("语言", "Language"),
                None,
                "language locale i18n chinese english traditional 语言 語言 中文 简体 繁體 繁体 英文 跟随系统 跟隨系統",
            ),
            SettingKey::ThemeMode => (
                Page::Appearance,
                t!("settings-theme"),
                None,
                "appearance theme dark light auto 模式 颜色模式 外观 浅色 深色 跟随系统",
            ),
            SettingKey::Zoom => (
                Page::Appearance,
                t!("settings-ui-zoom"),
                None,
                "zoom scale 界面 缩放 比例",
            ),
            SettingKey::UiFont => (
                Page::Appearance,
                t!("settings-ui-font"),
                None,
                "ui font family appearance 界面 字体 后备",
            ),
            SettingKey::UiSize => (
                Page::Appearance,
                t!("settings-ui-size"),
                None,
                "ui font size appearance 界面 字体 大小 字号",
            ),
            SettingKey::UiFontWeight => (
                Page::Appearance,
                t!("settings-font-weight"),
                None,
                "ui font weight appearance 界面 字体 粗细 字重",
            ),
            SettingKey::TermFont => (
                Page::Appearance,
                t!("settings-terminal-font"),
                None,
                "terminal font family mono 终端 字体 等宽 后备",
            ),
            SettingKey::TermSize => (
                Page::Appearance,
                t!("settings-terminal-size"),
                None,
                "font size terminal 终端 字体 大小 字号",
            ),
            SettingKey::TermFontWeight => (
                Page::Appearance,
                t!("settings-terminal-font-weight"),
                None,
                "terminal font weight 终端 字体 粗细 字重",
            ),
            SettingKey::CursorStyle => (
                Page::Appearance,
                t!("settings-cursor-style"),
                None,
                "cursor style block line underline 形状 方块 竖线 下划线",
            ),
            SettingKey::CursorBlinking => (
                Page::Appearance,
                t!("settings-terminal-cursor-blinking"),
                None,
                "cursor blinking 闪烁",
            ),
            SettingKey::TermLineHeight => (
                Page::Appearance,
                tr("终端行高", "Terminal Line Height"),
                None,
                "line height spacing terminal 行高 行距 间距",
            ),
            SettingKey::TermPadding => (
                Page::Appearance,
                tr("窗格内边距", "Pane Padding"),
                None,
                "padding margin inset pane 内边距 边距 留白",
            ),
            SettingKey::Scrollback => (
                Page::Terminal,
                tr("回滚行数", "Scrollback Lines"),
                None,
                "scrollback history 缓冲 历史 回滚",
            ),
            SettingKey::Contrast => (
                Page::Appearance,
                tr("最低对比度", "Minimum Contrast"),
                None,
                "contrast minimum 保护 对比度 可读性",
            ),
            SettingKey::BoldBright => (
                Page::Appearance,
                tr("粗体显示为亮色", "Bold as Bright"),
                None,
                "bold bright ansi 粗体 亮色",
            ),
            SettingKey::DefaultShell => (
                Page::Terminal,
                t!("settings-terminal-shell"),
                None,
                "shell zsh bash fish 默认 shell 终端",
            ),
            SettingKey::StartFolder => (
                Page::Terminal,
                t!("settings-terminal-start-folder"),
                None,
                "start folder cwd directory 启动 目录 工作目录",
            ),
            SettingKey::OptionAsMeta => (
                Page::Interaction,
                t!("settings-terminal-option-as-meta"),
                None,
                "option alt meta key esc 键 左侧 右侧",
            ),
            SettingKey::ShiftEnterNewline => (
                Page::Interaction,
                tr("Shift+Enter 换行序列", "Shift+Enter Newline Sequence"),
                Some(tr(
                    "在普通模式下发送 CSI 13;2u，便于 Agent 多行输入",
                    "Send CSI 13;2u outside Kitty mode for multi-line input in Agents",
                )),
                "shift enter newline kitty csi 13 2u claude codex 换行 多行",
            ),
            SettingKey::RightClick => (
                Page::Interaction,
                t!("settings-terminal-right-click"),
                Some(t!("settings-terminal-right-click-desc")),
                "right click menu copy paste 右键 菜单 复制 粘贴",
            ),
            SettingKey::CopyOnSelect => (
                Page::Interaction,
                t!("settings-terminal-copy-on-select"),
                None,
                "copy select clipboard 选中即复制 复制 剪贴板",
            ),
            SettingKey::ShellIntegration => (
                Page::Integration,
                tr("按命令分块并追踪目录", "Command blocks and directory tracking"),
                None,
                "shell integration block 命令块 目录 集成",
            ),
            SettingKey::Prompt => (
                Page::Integration,
                tr("优化提示符", "Enhanced Prompt"),
                Some(t!("settings-terminal-prompt-desc")),
                "prompt enhanced optimize 内置 优化 提示符 tinc",
            ),
            SettingKey::ClickToMoveCursor => (
                Page::Interaction,
                tr("单击移动光标", "Click to Move Cursor"),
                Some(tr("命令行内单击移光标（关闭后可用 ⌥+单击）", "Click prompt to move cursor (⌥+Click when off)")),
                "click cursor move prompt mouse 单击 光标 鼠标 命令行",
            ),
            SettingKey::WheelZoom => (
                Page::Interaction,
                if cfg!(target_os = "macos") {
                    tr("按住 ⌘ 滚轮缩放字号", "Hold ⌘ + Scroll to Zoom")
                } else {
                    tr("按住 Ctrl 滚轮缩放字号", "Hold Ctrl + Scroll to Zoom")
                },
                None,
                "wheel zoom scroll font size pinch 滚轮 缩放 字号 触控板",
            ),
            SettingKey::RestoreSession => (
                Page::Terminal,
                tr("启动时恢复上次会话", "Restore Previous Session"),
                None,
                "terminal.restoreSession restore session tabs panes restart startup 恢复 会话 标签 窗格 启动 重启",
            ),
            SettingKey::RestoreOutput => (
                Page::Terminal,
                tr("异常退出后恢复输出", "Restore Output After Crash"),
                None,
                "restore output history restart crash 恢复 输出 重启 崩溃 异常 退出 会话",
            ),
            SettingKey::ConfirmClose => (
                Page::Terminal,
                tr("关闭运行中终端前确认", "Confirm Before Closing Active Terminal"),
                None,
                "confirm close 关闭 确认",
            ),
            SettingKey::CloseOnCleanExit => (
                Page::Terminal,
                tr("正常退出后关闭窗格", "Close on Clean Exit"),
                Some(tr(
                    "退出码为 0 时自动关闭（关闭后保留输出，按回车重开）",
                    "Auto-close on exit code 0 (turn off to keep output)",
                )),
                "exit close pane keep command 退出 关闭 保留 输出 窗格",
            ),
            SettingKey::Osc52Write => (
                Page::Interaction,
                tr("剪贴板写入", "Clipboard Write"),
                Some(tr(
                    "允许终端程序写入系统剪贴板",
                    "Allow terminal programs to write to the system clipboard",
                )),
                "osc52 clipboard copy security paste 剪贴板 写入 安全",
            ),
            SettingKey::BellMode => (
                Page::Interaction,
                tr("响铃提醒", "Terminal Bell"),
                None,
                "bell alert sound flash visual 响铃 铃声 闪烁 提示音",
            ),
            SettingKey::BellSound => (
                Page::Interaction,
                tr("提示音效", "Bell Sound"),
                None,
                "bell sound alert audio glass beep 响铃 声音 音效 提示音",
            ),
            SettingKey::AgentNotifySound => (
                Page::Agent,
                tr("提示音效", "Notification Sound"),
                None,
                "agent notify sound alert audio glass beep 通知 声音 音效 提示音",
            ),
            SettingKey::LocalKeepAlive => (
                Page::Integration,
                tr("本地后台保活", "Local Keep-Alive"),
                Some(tr(
                    "仅保活运行中的任务或 Agent，空闲自动结束",
                    "Keep running tasks or Agents; exit idle shells",
                )),
                "local keep alive persistent daemon busy active only all off 本地 后台 保活 守护进程 仅活跃 仅运行中 全部 关闭 集成",
            ),
            SettingKey::TerminalBackend => (
                Page::Integration,
                tr("默认使用 Herdr", "Use Herdr by Default"),
                Some(tr(
                    "支持远程机器、外部附加与跨端协同",
                    "For remote machines, external attach & cross-device sync",
                )),
                "default backend herdr core hc remote cross device 默认 后端 远程 跨端 集成",
            ),
            SettingKey::HcPath => (
                Page::Integration,
                tr("输入 hc 路径或自动检测", "hc Path (or Auto-detect)"),
                None,
                "hc path binary herdr core 路径 可执行文件 后端 集成",
            ),
            SettingKey::WindowOpacity => (
                Page::Appearance,
                tr("背景不透明度", "Background Opacity"),
                None,
                "opacity transparent alpha 透明 不透明度 背景 窗口",
            ),
            SettingKey::WindowVibrancy => (
                Page::Appearance,
                tr("毛玻璃背景", "Background Vibrancy"),
                None,
                "vibrancy blur glass frosted scope chrome whole frame pane tab 毛玻璃 模糊 透明 背景 范围 关闭 外框 整窗 窗格 标签 macos",
            ),
            SettingKey::QuickTerminalPosition => (
                Page::Terminal,
                tr("停靠位置", "Position"),
                None,
                "quick terminal position dock edge top bottom left right center 下拉 终端 位置 顶部 底部 左侧 右侧 居中",
            ),
            SettingKey::QuickTerminalWidth => (
                Page::Terminal,
                tr("屏幕宽度占比", "Width"),
                None,
                "quick terminal width size 下拉 终端 宽度 比例",
            ),
            SettingKey::QuickTerminalHeight => (
                Page::Terminal,
                tr("屏幕高度占比", "Height"),
                None,
                "quick terminal height size 下拉 终端 高度 比例",
            ),
            SettingKey::QuickTerminalAnimate => (
                Page::Terminal,
                tr("过渡动画", "Transition Animation"),
                None,
                "quick terminal animate animation slide fade 下拉 终端 动画 滑入 淡入",
            ),
            SettingKey::QuickTerminalHideOnBlur => (
                Page::Terminal,
                tr("失焦自动隐藏", "Hide on Blur"),
                None,
                "quick terminal blur hide focus 下拉 终端 失焦 自动 隐藏",
            ),
            SettingKey::InlineAgentEnabled => (
                Page::Agent,
                tr("终端快捷指令", "Inline Commands"),
                Some(tr(
                    "在空命令行输入问号呼出无交互 Agent 执行单次任务",
                    "Start a line with ? to run a one-shot headless Agent",
                )),
                "agent inline command question prompt headless 快捷指令 问号 行内 指令 ? ？ 呼出",
            ),
            SettingKey::RemoteMdRender => (
                Page::Integration,
                tr("远程 Markdown 渲染", "Remote Markdown Render"),
                Some(tr(
                    "SSH/远程快捷指令经本机 acp-tty md-render 流式渲染",
                    "Stream remote inline Agent output via local acp-tty md-render",
                )),
                "remote ssh markdown md-render acp-tty osc 7502 远程 渲染 表格 流式",
            ),
            SettingKey::DefaultAgent => (
                Page::Agent,
                tr("默认 Agent", "Default Agent"),
                Some(tr(
                    "点击徽标或按 Tab 切换 Agent",
                    "Click the badge or press Tab to switch Agent",
                )),
                "default agent claude codex agy opencode grok copilot tab badge 默认 自动选择 快捷指令 徽标 切换",
            ),
            SettingKey::InlineAgentPermissionMode => (
                Page::Agent,
                tr("权限模式", "Permission Mode"),
                None,
                "agent permission write allow all sandbox yolo approve 权限模式 默认安全 允许修改工作区 全部允许 只读 快捷指令",
            ),
            SettingKey::InlineAgentExtraArgs => (
                Page::Agent,
                tr("附加 CLI 参数", "Extra CLI Arguments"),
                None,
                "agent extra args flags model cli 附加 参数 命令 模板 预览 快捷指令",
            ),
            SettingKey::InlineAgentContinue => (
                Page::Agent,
                tr("自动续接同窗格对话", "Auto-Continue Session"),
                Some(tr(
                    "同一窗格在同一目录连续追问时自动续接上次对话，切换目录或新开窗格后重置",
                    "Continue the last session on follow-up prompts in the same pane & folder",
                )),
                "agent continue resume session follow up 自动 续接 对话 上下文 --continue",
            ),
            SettingKey::InlineAgentAttachErrorContext => (
                Page::Agent,
                tr("附带上一条失败命令上下文", "Attach Last Failed Command Context"),
                None,
                "agent error context osc 133 failed command 上下文 失败 命令 自动附带",
            ),
            SettingKey::AgentNotify => (
                Page::Agent,
                tr("Agent 完成、出错或等待确认时提醒", "Alert on Agent done, error, or input"),
                None,
                "agent notify notification sound alert mcp hooks skill 通知 提醒 提示音 系统通知 不通知 集成",
            ),
        };
        SettingSpec {
            page,
            title,
            desc,
            keywords,
        }
    }
}

/// 设置浮层内可点击部件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    /// 右上角关闭按钮（`×`）。
    Close,
    /// 卡片外的全屏半透明遮罩（点击关闭设置，但不触发关闭按钮的工具提示）。
    Backdrop,
    /// 左侧顶部搜索框。
    Search,
    /// 左侧分类栏切换页。
    Page(Page),
    /// 打开超过 2 项的多选设置下拉菜单。
    SettingMenu(SettingKey),
    /// 选择指定深浅色主题下标。
    NamedTheme(bool, usize),
    /// 界面缩放 `-` / `+`。
    Zoom(bool),
    /// 打开界面字体选择菜单。
    UiFontMenu,
    /// 界面字号 `-` / `+`。
    UiSize(bool),
    /// 界面字重 `-` / `+`。
    UiFontWeight(bool),
    /// 打开终端字体选择菜单。
    TermFontMenu,
    /// 终端字号 `-` / `+`。
    TermSize(bool),
    /// 终端字重 `-` / `+`。
    TermFontWeight(bool),
    /// 终端光标闪烁开关。
    CursorBlinking,
    /// 终端行高 `-` / `+`。
    TermLineHeight(bool),
    /// 终端内边距 `-` / `+`。
    TermPadding(bool),
    /// 回滚行数 `-` / `+`。
    Scrollback(bool),
    /// 最低对比度 `-` / `+`。
    Contrast(bool),
    /// 打开默认 Shell 选择菜单。
    DefaultShellMenu,
    /// 打开启动目录选择菜单。
    StartFolderMenu,
    HcPathInput,
    /// 切换终端右键单击行为。
    RightClick(TerminalRightClick),
    /// 选中即复制开关。
    CopyOnSelect,
    /// 命令行单击移动光标开关。
    ClickToMoveCursor,
    /// 滚轮缩放终端字号开关。
    WheelZoom,
    /// 粗体显示为亮色开关。
    BoldBright,
    /// Shell 集成开关。
    ShellIntegration,
    /// 自定义提示符开关。
    Prompt,
    /// 恢复上次终端会话开关。
    RestoreSession,
    /// 恢复终端输出开关。
    RestoreOutput,
    /// 关闭忙碌终端确认开关。
    ConfirmClose,
    /// 正常退出后自动关闭窗格开关。
    CloseOnCleanExit,
    /// 切换本地后台保活策略（关闭 / 仅活跃 / 全部）。
    LocalKeepAlive(LocalKeepAlive),
    /// 切换是否默认使用 `herdr-core` 作为新建终端后端。
    TerminalBackend,
    /// 清理内置保活守护进程中所有未附加的后台会话。
    PrunePtyDaemon,
    /// 调节窗口背景不透明度 `-` / `+`。
    WindowOpacity(bool),
    /// 切换 macOS 毛玻璃背景模式（关闭 / 外框 / 整窗）。
    WindowVibrancy(WindowVibrancyMode),
    /// 切换主题颜色模式（跟随系统 / 浅色 / 深色）。
    ThemeMode(ThemeChoice),
    /// 切换终端光标样式（方块 / 竖线 / 下划线）。
    CursorStyle(CursorStyle),
    /// 切换 OSC 52 剪贴板写入策略（允许 / 询问 / 禁止）。
    Osc52Write(Osc52Policy),
    /// 切换行内 Agent 快捷指令权限模式（安全 / 工作区 / 全部）。
    InlineAgentPermissionMode(crate::agent::AgentPermissionMode),
    /// 切换 Agent 任务通知方式（不通知 / 系统通知 / 提示音）。
    AgentNotify(AgentNotifyMode),
    /// 调节下拉终端宽度 `-` / `+`。
    QuickTerminalWidth(bool),
    /// 调节下拉终端高度 `-` / `+`。
    QuickTerminalHeight(bool),
    /// 切换下拉终端展开过渡动画。
    QuickTerminalAnimate,
    /// 切换下拉终端失焦自动隐藏。
    QuickTerminalHideOnBlur,
    /// 切换启用终端 `!` / `！` 快捷指令。
    InlineAgentEnabled,
    RemoteMdRender,
    /// 打开「默认 Agent」选择菜单。
    DefaultAgentMenu,
    /// 点击「附加 CLI 参数」输入框。
    AgentExtraArgsInput,
    /// 切换同窗格同目录自动续接对话。
    InlineAgentContinue,
    /// 切换附带上一条失败命令上下文（OSC 133）。
    InlineAgentAttachErrorContext,
    /// 将某项设置恢复默认。
    Reset(SettingKey),
    /// 切换是否将 Tinc 设为 macOS 默认终端。
    #[cfg(target_os = "macos")]
    ToggleDefaultTerminal,
    /// 安装、更新或卸载 `/usr/local/bin/tinc` 命令行入口。
    #[cfg(target_os = "macos")]
    ToggleShellCommand,
    /// 安装或更新 `herdr-core`（`hc`）命令行工具。
    InstallHerdrCore,
    /// 一键安装或更新指定 AI Agent 的 Skill 与 Hooks。
    InstallAgent(crate::agent::AgentKind),
    /// 重新检测本机已安装的 AI Agent 及其集成状态。
    RefreshAgents,
    /// 复制内置 MCP Server JSON 配置到剪贴板。
    CopyMcpConfig,
    /// 复制远程 SSH/tmux Hooks 一键安装脚本到剪贴板。
    CopyRemoteHooks,
    /// 复制「Agent」页无交互命令模板预览到剪贴板。
    CopyCommandPreview,
    /// 切换在普通模式下 `Shift+Enter` 发送 `CSI 13;2u`。
    ShiftEnterNewline,
    /// 打开全局配置文件（`config.json`）。
    OpenConfig,
    /// 「关于」页点击版本号触发检查更新。
    CheckUpdates,
    /// 「关于」页点击「软件更新」行右侧操作按钮。
    UpdateAction,
    /// 「关于」页点击「更新日志」行右侧按钮。
    ReleaseNotes,
    /// 「关于」页切换「每日自动检查更新」。
    AutoCheckUpdates,
    /// 点击某条快捷键的按键帽进入录制态。
    RecordShortcut(crate::app::shortcuts::ShortcutAction),
    /// 单项恢复某条快捷键为默认值。
    ResetShortcut(crate::app::shortcuts::ShortcutAction),
    /// 快捷键页顶部「全部恢复默认」按钮。
    ResetAllShortcuts,
    /// 确认替换冲突快捷键或确认绑定高危组合键。
    ConfirmShortcutPending,
    /// 取消当前快捷键录制态。
    CancelShortcutRecord,
    /// 卡片主体（吞掉点击避免穿透关闭）。
    Card,
}

/// 设置浮层点击结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitEffect {
    /// 无配置变化。
    None,
    /// 配置已修改，需要保存并广播。
    ConfigChanged,
    /// `herdr-core` 独立配置已修改，需要写回 `config.json` 的 `"tinc"."hc"` 子节。
    HcConfigChanged,
    /// Tinc 独立偏好已修改，需要写回 `config.json` 的 `"tinc"` 节。
    PrefsChanged,
    /// 点击了左侧搜索框，需要将焦点切到 `Focus::SettingsSearch`。
    FocusSearch,
    /// 点击了「界面字体」选择框，需要弹出原生字体菜单。
    OpenUiFontMenu,
    /// 点击了「终端字体」选择框，需要弹出原生字体菜单。
    OpenTermFontMenu,
    /// 点击了「默认 Shell」选择框，需要弹出原生菜单。
    OpenDefaultShellMenu,
    /// 点击了「启动目录」选择框，需要弹出原生菜单。
    OpenStartFolderMenu,
    FocusHcPath,
    /// 点击了「默认 Agent」选择框，需要弹出原生菜单。
    OpenDefaultAgentMenu,
    /// 点击了「附加 CLI 参数」输入框，需要将焦点切到 `Focus::SettingsAgentArgs`。
    FocusAgentExtraArgs,
    /// 点击了多选设置下拉框，需要弹出对应原生菜单。
    OpenSettingMenu(SettingKey),
    /// 点击了「设为默认终端 / 恢复系统终端」。
    #[cfg(target_os = "macos")]
    ToggleDefaultTerminal,
    /// 点击了「安装 / 更新 / 卸载 tinc 命令」。
    #[cfg(target_os = "macos")]
    ToggleShellCommand,
    /// 点击了「安装 / 更新 herdr-core」。
    InstallHerdrCore,
    /// 点击了「清理后台会话」清理内置保活守护进程中未附加的会话。
    PrunePtyDaemon,
    /// 点击了「一键配置 / 重新配置」安装指定 AI Agent 集成。
    InstallAgent(crate::agent::AgentKind),
    /// 点击了「复制配置」复制 MCP Server JSON 配置。
    CopyMcpConfig,
    /// 点击了「复制脚本」复制远程 Hooks 安装脚本。
    CopyRemoteHooks,
    /// 点击了「Agent」页命令预览行右侧的「复制」按钮。
    CopyCommandPreview,
    /// 点击了「打开」打开全局配置文件 `config.json`。
    OpenConfig,
    /// 点击了版本号，需要在主窗口触发检查更新。
    CheckUpdates,
    /// 点击了「关于 → 软件更新」行右侧按钮。
    UpdateAction,
    /// 点击了「关于 → 更新日志」行右侧按钮。
    OpenReleaseNotes,
    /// 需要异步刷新「集成」页的 `herdr-core` 与系统集成状态。
    RefreshIntegration { force: bool },
    /// 需要通过统一外壳通道异步检测本机已安装 AI Agent（`force = true` 强制重扫）。
    RefreshAgents { force: bool },
    /// 点击某条快捷键的按键帽进入录制态。
    StartShortcutRecord(crate::app::shortcuts::ShortcutAction),
    /// 单项恢复某条快捷键为默认值。
    ResetShortcut(crate::app::shortcuts::ShortcutAction),
    /// 全部恢复默认快捷键。
    ResetAllShortcuts,
    /// 确认替换冲突或绑定高危组合键。
    ConfirmShortcutPending,
    /// 取消当前快捷键录制态。
    CancelShortcutRecord,
    /// 用户选择了「全部允许」权限模式，需先弹出安全确认浮层再正式生效。
    ConfirmAgentAllowAll,
}

/// 设置「集成」页后台探测的结果快照（避免在 UI 线程同步阻塞文件系统 / PATH / `LaunchServices`）。
pub(crate) struct SettingsProbeResult {
    pub hc_bin_path: Option<String>,
    pub pty_daemon_status: Option<tinc_pty::client::DaemonProbeInfo>,
    #[cfg(target_os = "macos")]
    pub default_terminal: bool,
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    pub clear_notices: bool,
}

/// 设置页异步交互动作结果（避免安装 Agent Hooks/Skill 或切换默认终端阻塞主线程）。
pub(crate) enum SettingsActionResult {
    AgentInstalled {
        kind: crate::agent::AgentKind,
        result: Result<(), String>,
        installed_agents: Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>,
    },
    PtyDaemonPruned {
        result: Result<Option<tinc_pty::client::DaemonProbeInfo>, String>,
    },
    #[cfg(target_os = "macos")]
    DefaultTerminalToggled(bool),
}

/// 「关于」页图标首次入场时长（毫秒）。
pub(crate) const ABOUT_LOGO_INTRO_MS: f32 = 550.0;
/// 「关于」页图标主循环周期（毫秒）。
pub(crate) const ABOUT_LOGO_CYCLE_MS: f32 = 2800.0;
/// 「关于」页图标变形阶段的帧间隔（约 30 fps）。
pub(crate) const ABOUT_LOGO_FRAME_MS: u64 = 33;
/// 「关于」页图标变形阶段的唤醒间隔（约 30 fps）。
pub(crate) const ABOUT_LOGO_MORPH_INTERVAL: Duration = Duration::from_millis(ABOUT_LOGO_FRAME_MS);
/// 计算「关于」页图标在已播放 `ms` 毫秒时距下一帧的等待时长（停顿期直睡到停顿结束，变形期 ~30 fps）。
pub(crate) fn about_logo_next_delay_for(ms: f32) -> Duration {
    if ms <= ABOUT_LOGO_INTRO_MS {
        return ABOUT_LOGO_MORPH_INTERVAL;
    }
    let cycle = (ms - ABOUT_LOGO_INTRO_MS) % ABOUT_LOGO_CYCLE_MS;
    let delay_ms = if (900.0..1400.0).contains(&cycle) {
        ((1400.0 - cycle).ceil() as u64).max(ABOUT_LOGO_FRAME_MS)
    } else if cycle >= 2300.0 {
        ((ABOUT_LOGO_CYCLE_MS - cycle).ceil() as u64).max(ABOUT_LOGO_FRAME_MS)
    } else {
        ABOUT_LOGO_FRAME_MS
    };
    Duration::from_millis(delay_ms)
}

/// 设置「集成」页后台探测结果的缓存有效期（TTL），避免反复切页重复扫描。
const INTEGRATION_PROBE_TTL: Duration = Duration::from_secs(30);

/// 设置浮层状态。
pub(crate) struct SettingsUi {
    /// 是否打开。
    pub open: bool,
    /// 当前选中页面。
    pub page: Page,
    /// 左侧顶部的设置搜索输入框。
    pub search: TextField,
    /// 「集成」页的自定义 `hc` 可执行文件路径输入框。
    pub hc_path: TextField,
    /// 「Agent」页的附加 CLI 参数输入框（位于 `Box<SettingsUi>` 内，不增加 `TincApp` 内联体积）。
    pub agent_extra_args: TextField,
    /// 右侧内容滚动偏移（逻辑像素）。
    pub scroll: f32,
    /// 上次绘制计算出的最大滚动量。
    pub max_scroll: f32,
    /// 鼠标悬停的部件。
    pub hover: Option<Hit>,
    /// 本帧命中列表（由前到后匹配）。
    pub hits: Vec<(Rect, Hit)>,
    /// 「关于」页图标逐层出现动画的起始时刻。
    pub about_logo_at: Option<Instant>,
    /// 「关于」页展示的软件更新实时状态（由外壳跨窗口同步）。
    pub update_state: crate::app::update::UpdateUiState,
    /// 设置浮层打开时缓存的背景画面快照（含半透明遮罩），避免交互与动画期间重复绘制底层终端。
    pub backdrop: Option<cpui_render::Capture>,
    /// 最近一次捕获或因 PTY 刷新设置浮层背景快照的时刻（用于 300ms 节流）。
    pub backdrop_at: Option<Instant>,
    /// Tinc 当前是否为 macOS 系统默认终端。
    #[cfg(target_os = "macos")]
    pub default_terminal: bool,
    /// `/usr/local/bin/tinc` 当前的安装状态。
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    /// 是否正在等待 macOS 管理员授权完成安装或卸载。
    #[cfg(target_os = "macos")]
    pub shell_command_busy: bool,
    /// 最近一次安装或卸载命令行入口的简短提示（文案，是否错误）。
    #[cfg(target_os = "macos")]
    pub shell_command_notice: Option<(String, bool)>,
    /// 当前探测到的 `herdr-core`（`hc`）可执行文件路径；未安装时为 `None`。
    pub hc_bin_path: Option<String>,
    /// 是否正在后台下载并安装 `herdr-core`。
    pub hc_installing: bool,
    /// 最近一次安装 `herdr-core` 的结果提示（文案，是否错误）。
    pub hc_install_notice: Option<(String, bool)>,
    /// 内置本地保活守护进程（`tinc pty-daemon`）的最近一次后台探测快照。
    pub pty_daemon_status: Option<tinc_pty::client::DaemonProbeInfo>,
    /// 是否正在后台执行「清理后台会话」。
    pub pty_daemon_pruning: bool,
    /// 最近一次清理内置保活后台会话的反馈提示（文案，是否错误）。
    pub pty_daemon_notice: Option<(String, bool)>,
    /// 本机已检测到的 AI Coding Agent（Claude / Codex / Antigravity / OpenCode）及其本地集成状态。
    pub installed_agents: Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>,
    /// 最近一次点击安装某个 AI Agent 的简短反馈（目标 Agent，文案，是否错误）。
    pub agent_notice: Option<(crate::agent::AgentKind, String, bool)>,
    /// MCP Server JSON 配置刚被复制的反馈提示。
    pub mcp_copied: bool,
    /// 远程 Agent Hooks 安装脚本刚被复制的反馈提示。
    pub remote_hooks_copied: bool,
    /// 「Agent」页无交互命令预览刚被复制的反馈提示。
    pub command_preview_copied: bool,
    /// 后台异步探测结果通道（仅在进入「集成」页或显式刷新时触发）。
    probe_rx: Option<mpsc::Receiver<SettingsProbeResult>>,
    /// 后台设置操作（安装 Agent、切换默认终端）持久化结果发送端（避免并发点击互相覆盖）。
    action_tx: mpsc::Sender<SettingsActionResult>,
    /// 后台设置操作持久化结果接收端。
    action_rx: mpsc::Receiver<SettingsActionResult>,
    /// 正在执行「一键配置」的 AI Agent 集合（防止重复并发触发）。
    pub installing_agents: std::collections::HashSet<crate::agent::AgentKind>,
    /// 是否正在后台切换系统默认终端。
    #[cfg(target_os = "macos")]
    pub toggling_default_terminal: bool,
    /// 是否正在后台探测系统集成与 AI Agent 状态。
    pub probe_in_flight: bool,
    /// 最近一次后台探测完成时刻（用于 `TTL` 缓存）。
    probe_at: Option<Instant>,
    /// 当前弹出的通用设置项下拉菜单所属的设置项。
    pub active_popup_key: Option<SettingKey>,
    /// 当前正在录制的快捷键状态（位于 `Box<SettingsUi>` 内，不增加 `TincApp` 内联体积）。
    pub recorder: Option<crate::app::shortcuts::ShortcutRecorder>,
}

impl Default for SettingsUi {
    fn default() -> Self {
        let (action_tx, action_rx) = mpsc::channel();
        Self {
            open: false,
            page: Page::Appearance,
            search: TextField::default(),
            hc_path: TextField::default(),
            agent_extra_args: TextField::default(),
            scroll: 0.0,
            max_scroll: 0.0,
            hover: None,
            hits: Vec::new(),
            about_logo_at: None,
            backdrop: None,
            backdrop_at: None,
            #[cfg(target_os = "macos")]
            default_terminal: false,
            #[cfg(target_os = "macos")]
            shell_command_status: crate::shell_command::InstallStatus::NotInstalled,
            #[cfg(target_os = "macos")]
            shell_command_busy: false,
            #[cfg(target_os = "macos")]
            shell_command_notice: None,
            hc_bin_path: None,
            hc_installing: false,
            hc_install_notice: None,
            pty_daemon_status: None,
            pty_daemon_pruning: false,
            pty_daemon_notice: None,
            installed_agents: Vec::new(),
            agent_notice: None,
            mcp_copied: false,
            remote_hooks_copied: false,
            command_preview_copied: false,
            probe_rx: None,
            update_state: crate::app::update::UpdateUiState::default(),
            action_tx,
            action_rx,
            installing_agents: std::collections::HashSet::new(),
            #[cfg(target_os = "macos")]
            toggling_default_terminal: false,
            probe_in_flight: false,
            probe_at: None,
            active_popup_key: None,
            recorder: None,
        }
    }
}

/// 后台 PTY 输出触发设置浮层背景快照重捕的最小间隔。
const BACKDROP_PTY_THROTTLE: Duration = Duration::from_millis(300);

impl SettingsUi {
    /// 使已缓存的设置背景快照失效（主题、窗口尺寸或非 PTY 状态变化时调用）。
    pub(crate) fn invalidate_backdrop(&mut self) {
        self.backdrop = None;
        self.backdrop_at = None;
    }

    /// 后台 PTY 输出时节流失效设置背景快照：浮层已打开且快照存在时至少间隔 300ms 才重捕，
    /// 避免每次终端刷新都触发底层整屏重绘与全屏截图拷贝。
    pub(crate) fn invalidate_backdrop_pty(&mut self, now: Instant) {
        if !self.open || self.backdrop.is_none() {
            self.backdrop = None;
            self.backdrop_at = None;
            return;
        }
        if self
            .backdrop_at
            .is_none_or(|at| now.duration_since(at) >= BACKDROP_PTY_THROTTLE)
        {
            self.backdrop = None;
            self.backdrop_at = Some(now);
        }
    }

    /// 测试辅助：判断是否处于 PTY 背景快照节流窗口内。
    #[cfg(test)]
    pub(crate) fn should_throttle_backdrop_pty(&self, now: Instant) -> bool {
        self.open
            && self
                .backdrop_at
                .is_some_and(|at| now.duration_since(at) < BACKDROP_PTY_THROTTLE)
    }

    /// 打开设置浮层（不阻塞 UI 线程，系统集成与 Agent 探测按需在后台执行）。
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.scroll = 0.0;
        self.hover = None;
        self.mcp_copied = false;
        self.remote_hooks_copied = false;
        self.command_preview_copied = false;
        self.agent_notice = None;
        self.invalidate_backdrop();
        self.about_logo_at = (self.page == Page::About).then(Instant::now);
    }

    /// 在后台线程异步探测 `herdr-core`、AI Agent 与系统集成状态，完成后唤醒主线程。
    ///
    /// `force` 为 `false` 且探测正在进行或结果仍在 TTL 有效期内时直接复用缓存。
    pub(crate) fn spawn_integration_probe(
        &mut self,
        hc: HcConfig,
        wake: Arc<dyn Fn() + Send + Sync>,
        clear_notices: bool,
        force: bool,
    ) {
        if !force
            && (self.probe_in_flight
                || self
                    .probe_at
                    .is_some_and(|at| at.elapsed() < INTEGRATION_PROBE_TTL))
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.probe_rx = Some(rx);
        self.probe_in_flight = true;
        let _ = std::thread::Builder::new()
            .name("tinc-settings-probe".to_owned())
            .spawn(move || {
                crate::app::hc::invalidate_hc_bin_cache();
                let result = SettingsProbeResult {
                    hc_bin_path: crate::app::hc::resolve_hc_bin(&hc),
                    pty_daemon_status: tinc_pty::client::DaemonClient::probe_active_info(),
                    #[cfg(target_os = "macos")]
                    default_terminal: crate::macos::is_default_terminal(),
                    #[cfg(target_os = "macos")]
                    shell_command_status: crate::shell_command::current_status(),
                    clear_notices,
                };
                let _ = tx.send(result);
                wake();
            });
    }

    /// 非阻塞消费后台探测结果，若有更新返回 `true`。
    pub(crate) fn poll_probe(&mut self) -> bool {
        let Some(rx) = &self.probe_rx else {
            return false;
        };
        let mut latest = None;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(res) => latest = Some(res),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if let Some(res) = latest {
            self.hc_bin_path = res.hc_bin_path;
            self.pty_daemon_status = res.pty_daemon_status;
            if res.clear_notices && !self.hc_installing {
                self.hc_install_notice = None;
            }
            if res.clear_notices && !self.pty_daemon_pruning {
                self.pty_daemon_notice = None;
            }
            #[cfg(target_os = "macos")]
            {
                self.default_terminal = res.default_terminal;
                self.shell_command_status = res.shell_command_status;
                if res.clear_notices && !self.shell_command_busy {
                    self.shell_command_notice = None;
                }
            }
            self.probe_in_flight = false;
            self.probe_rx = None;
            self.probe_at = Some(Instant::now());
            return true;
        }
        if disconnected {
            self.probe_in_flight = false;
            self.probe_rx = None;
        }
        false
    }

    /// 在后台线程执行 AI Agent Hooks/Skill 安装并刷新状态，完成后通过 `wake` 通知主线程。
    pub(crate) fn spawn_install_agent(
        &mut self,
        kind: crate::agent::AgentKind,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if !self.installing_agents.insert(kind) {
            return;
        }
        let tx = self.action_tx.clone();
        self.agent_notice = Some((
            kind,
            tr("正在配置…", "Configuring…").to_owned(),
            false,
        ));
        let _ = std::thread::Builder::new()
            .name("tinc-agent-install".to_owned())
            .spawn(move || {
                let result = crate::agent::install_all_for(kind).map(|_| ());
                let installed_agents = if result.is_ok() {
                    crate::agent::detect_installed_agents()
                } else {
                    Vec::new()
                };
                let _ = tx.send(SettingsActionResult::AgentInstalled {
                    kind,
                    result,
                    installed_agents,
                });
                wake();
            });
    }

    /// 在后台线程切换 macOS 系统默认终端设置并回读最新状态。
    #[cfg(target_os = "macos")]
    pub(crate) fn spawn_toggle_default_terminal(
        &mut self,
        next: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if self.toggling_default_terminal {
            return;
        }
        self.toggling_default_terminal = true;
        let tx = self.action_tx.clone();
        self.default_terminal = next;
        let _ = std::thread::Builder::new()
            .name("tinc-default-term".to_owned())
            .spawn(move || {
                let _ = crate::macos::set_default_terminal(next);
                let actual = crate::macos::is_default_terminal();
                let _ = tx.send(SettingsActionResult::DefaultTerminalToggled(actual));
                wake();
            });
    }

    /// 在后台线程清理内置保活守护进程中所有未附加的后台会话，完成后刷新状态并唤醒主线程。
    pub(crate) fn spawn_prune_pty_daemon(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        if self.pty_daemon_pruning {
            return;
        }
        self.pty_daemon_pruning = true;
        self.pty_daemon_notice = None;
        let tx = self.action_tx.clone();
        let _ = std::thread::Builder::new()
            .name("tinc-pty-prune".to_owned())
            .spawn(move || {
                let result = tinc_pty::client::prune_active_detached();
                let _ = tx.send(SettingsActionResult::PtyDaemonPruned { result });
                wake();
            });
    }

    /// 非阻塞消费后台设置操作结果，若有更新返回 `true`。
    pub(crate) fn poll_action(&mut self) -> bool {
        let mut items = Vec::new();
        while let Ok(item) = self.action_rx.try_recv() {
            items.push(item);
        }
        let changed = !items.is_empty();
        for item in items {
            match item {
                SettingsActionResult::AgentInstalled {
                    kind,
                    result,
                    installed_agents,
                } => {
                    self.installing_agents.remove(&kind);
                    match result {
                        Ok(()) => {
                            self.installed_agents = installed_agents;
                            let status = self
                                .installed_agents
                                .iter()
                                .find(|(k, _)| *k == kind)
                                .map(|(_, s)| s.summary())
                                .unwrap_or(tr("已配置", "Configured"));
                            self.agent_notice = Some((
                                kind,
                                if crate::i18n::is_en() {
                                    format!("Done ({status})")
                                } else {
                                    format!("已完成（{status}）")
                                },
                                false,
                            ));
                        }
                        Err(err) => {
                            self.agent_notice = Some((kind, err, true));
                        }
                    }
                }
                SettingsActionResult::PtyDaemonPruned { result } => {
                    self.pty_daemon_pruning = false;
                    match result {
                        Ok(status) => {
                            self.pty_daemon_status = status;
                            self.pty_daemon_notice = Some((
                                tr("已清理后台会话", "Pruned detached sessions").to_owned(),
                                false,
                            ));
                        }
                        Err(err) => {
                            self.pty_daemon_notice = Some((err, true));
                        }
                    }
                }
                #[cfg(target_os = "macos")]
                SettingsActionResult::DefaultTerminalToggled(actual) => {
                    self.toggling_default_terminal = false;
                    self.default_terminal = actual;
                }
            }
        }
        changed
    }

    /// 刷新 `herdr-core` 本地探测路径。
    pub(crate) fn refresh_hc_status(&mut self, hc: &HcConfig, clear_notice: bool) {
        self.hc_bin_path = crate::app::hc::resolve_hc_bin(hc);
        if clear_notice && !self.hc_installing {
            self.hc_install_notice = None;
        }
    }

    /// 关闭设置浮层。
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.hover = None;
        self.hits.clear();
        self.search.set_text("");
        self.about_logo_at = None;
        self.invalidate_backdrop();
        crate::view::clear_about_logo_caches();
        self.remote_hooks_copied = false;
        self.command_preview_copied = false;
    }

    /// 返回「关于」页图标循环变形动画已播放的毫秒数；未在关于页、正在搜索或未启动时返回 `None`。
    pub(crate) fn about_logo_build(&self) -> Option<f32> {
        if self.page != Page::About || self.searching() {
            return None;
        }
        let start = self.about_logo_at?;
        Some(start.elapsed().as_secs_f32() * 1000.0)
    }

    /// 返回「关于」页图标下次需要重绘的等待时长（静态停顿期直接睡到停顿结束，变形期按 ~30 fps 调度）。
    pub(crate) fn about_logo_next_delay(&self) -> Option<Duration> {
        Some(about_logo_next_delay_for(self.about_logo_build()?))
    }

    /// 当前是否处于搜索过滤状态。
    pub(crate) fn searching(&self) -> bool {
        !self.search.text().trim().is_empty()
    }

    /// 滚动内容区。
    pub(crate) fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll - dy).clamp(0.0, self.max_scroll);
    }

    /// 命中测试。
    pub(crate) fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .find(|(r, _)| r.contains(x, y))
            .map(|&(_, h)| h)
    }

    /// 返回本帧中指定部件的绘制区域。
    pub(crate) fn rect_of(&self, target: Hit) -> Option<Rect> {
        self.hits
            .iter()
            .find(|(_, hit)| *hit == target)
            .map(|&(rect, _)| rect)
    }
}


mod actions;
pub(crate) mod prefs;

pub(crate) use actions::{
    agent_menu_entries, apply_hit, apply_setting_choice, choose_primary_font,
    default_agent_menu_entries, default_shell_menu_entries, format_shell_command, is_changed,
    is_setting_enabled, setting_choice_label, setting_menu_entries, start_folder_menu_entries,
    term_font_menu_entries, toggle_fallback_font, ui_font_menu_entries,
};
pub(crate) use prefs::{
    AgentNotifyMode, BellMode, Osc52Policy, QuickTerminalHotkey, QuickTerminalPosition, TincPrefs,
    WindowVibrancyMode,
};

#[cfg(test)]
mod tests {
    use super::{
        ALL_SETTINGS, BellMode, Osc52Policy, Page, QuickTerminalPosition, SettingKey, SettingsUi,
        TincPrefs,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn invalidate_backdrop_pty_throttles_when_open_with_backdrop() {
        let mut ui = SettingsUi::default();
        let t0 = Instant::now();
        // 未打开或无 backdrop 时直接清零且不记录节流时刻。
        ui.invalidate_backdrop_pty(t0);
        assert!(ui.backdrop_at.is_none());

        // 模拟设置浮层打开且已有背景快照时的 300ms 节流边界。
        ui.open = true;
        ui.backdrop_at = Some(t0);
        assert!(ui.should_throttle_backdrop_pty(t0 + Duration::from_millis(150)));
        assert!(!ui.should_throttle_backdrop_pty(t0 + Duration::from_millis(300)));

        // 非 PTY 强制失效必须立即清除节流时刻。
        ui.invalidate_backdrop();
        assert!(ui.backdrop.is_none());
        assert!(ui.backdrop_at.is_none());
    }

    #[test]
    fn settings_sections_cover_all_settings_consistently_on_all_platforms() {
        assert_eq!(Page::ALL.len(), 7);
        for is_macos in [true, false] {
            let mut seen = Vec::new();
            for &page in Page::ALL {
                for section in page.sections_for_platform(is_macos) {
                    assert!(
                        !section.items.is_empty(),
                        "empty section on page {:?} (macos={is_macos})",
                        page
                    );
                    for &key in section.items {
                        assert!(
                            key.is_available_on(is_macos),
                            "unavailable key {:?} listed in page {:?} (macos={is_macos})",
                            key,
                            page
                        );
                        assert_eq!(
                            key.spec().page,
                            page,
                            "spec().page mismatch for {:?} (macos={is_macos})",
                            key
                        );
                        assert!(
                            !seen.contains(&key),
                            "duplicate key {:?} across sections (macos={is_macos})",
                            key
                        );
                        seen.push(key);
                    }
                }
            }

            let expected: Vec<SettingKey> = ALL_SETTINGS
                .into_iter()
                .filter(|&k| k.is_available_on(is_macos))
                .collect();
            assert_eq!(
                seen.len(),
                expected.len(),
                "section item count mismatch (macos={is_macos})"
            );
            for key in expected {
                assert!(
                    seen.contains(&key),
                    "missing key {:?} from Page::sections (macos={is_macos})",
                    key
                );
            }
            assert_eq!(SettingKey::QuickTerminalPosition.spec().page, Page::Terminal);
            assert_eq!(SettingKey::AgentNotify.spec().page, Page::Agent);
            assert_eq!(SettingKey::DefaultAgent.spec().page, Page::Agent);
        }
    }

    #[test]
    fn prefs_roundtrips_inline_agent_fields() {
        use crate::agent::{AgentKind, AgentPermissionMode};

        let mut prefs = TincPrefs::default();
        assert!(prefs.inline_agent_enabled);
        assert_eq!(prefs.default_agent, None);
        assert_eq!(prefs.inline_agent_permission, AgentPermissionMode::Safe);
        assert!(prefs.inline_agent_extra_args.is_empty());
        assert!(prefs.inline_agent_attach_error_context);

        prefs.inline_agent_enabled = false;
        prefs.default_agent = Some(AgentKind::GrokBuild);
        prefs.inline_agent_permission = AgentPermissionMode::AllowAll;
        prefs.inline_agent_extra_args = "--model grok-3".to_owned();
        prefs.inline_agent_attach_error_context = false;

        let json = prefs.to_json_string();
        assert!(json.contains("\"inlineAgentEnabled\": false"));
        assert!(json.contains("\"defaultAgent\": \"grok\""));
        assert!(!json.contains("\"inlineAgentSplit\""));
        assert!(json.contains("\"inlineAgentPermissionMode\": \"allow_all\""));
        assert!(json.contains("\"inlineAgentExtraArgs\": \"--model grok-3\""));
        assert!(json.contains("\"inlineAgentAttachErrorContext\": false"));

        let parsed = TincPrefs::from_json_str(&json);
        assert_eq!(parsed, prefs);

        // 兼容旧配置里可能写入的 "cursor" 别名、"inlineAgentAllowWrite" 与已移除的 "inlineAgentSplit"
        let legacy = TincPrefs::from_json_str(
            r#"{ "defaultAgent": "cursor", "inlineAgentSplit": true, "inlineAgentAllowWrite": true }"#,
        );
        assert_eq!(legacy.default_agent, Some(AgentKind::GrokBuild));
        assert_eq!(
            legacy.inline_agent_permission,
            AgentPermissionMode::WorkspaceWrite
        );
    }

    #[test]
    fn osc52_policy_roundtrips_and_defaults_to_ask() {
        for policy in [Osc52Policy::Allow, Osc52Policy::Ask, Osc52Policy::Deny] {
            assert_eq!(Osc52Policy::parse(policy.as_str()), policy);
        }
        assert_eq!(Osc52Policy::parse("unexpected"), Osc52Policy::Ask);
    }

    #[test]
    fn bell_mode_roundtrips_and_defaults_to_visual() {
        for mode in [
            BellMode::Off,
            BellMode::Visual,
            BellMode::Sound,
            BellMode::Both,
        ] {
            assert_eq!(BellMode::parse(mode.as_str()), mode);
        }
        assert_eq!(BellMode::parse("unexpected"), BellMode::Visual);
    }

    #[test]
    fn notification_sound_prefs_roundtrip_and_sparse_default() {
        let def = TincPrefs::default();
        assert_eq!(def.bell_sound, "Glass");
        assert_eq!(def.agent_notify_sound, "Glass");
        let json_def = def.to_json_string();
        assert!(!json_def.contains("bellSound"));
        assert!(!json_def.contains("agentNotifySound"));

        let custom = TincPrefs {
            bell_sound: "Ping".to_owned(),
            agent_notify_sound: String::new(),
            ..TincPrefs::default()
        };
        let json_custom = custom.to_json_string();
        assert!(json_custom.contains("\"bellSound\": \"Ping\""));
        assert!(json_custom.contains("\"agentNotifySound\": \"\""));
        let parsed = TincPrefs::from_json_str(&json_custom);
        assert_eq!(parsed.bell_sound, "Ping");
        assert_eq!(parsed.agent_notify_sound, "");

        // 仅在启用声音提醒时，对应的提示音效选项才可用。
        assert!(!super::is_setting_enabled(SettingKey::BellSound, &def));
        assert!(super::is_setting_enabled(SettingKey::AgentNotifySound, &def));
        let mut sound_bell = TincPrefs::default();
        sound_bell.bell_mode = BellMode::Sound;
        sound_bell.agent_notify = super::AgentNotifyMode::System;
        assert!(super::is_setting_enabled(SettingKey::BellSound, &sound_bell));
        assert!(!super::is_setting_enabled(SettingKey::AgentNotifySound, &sound_bell));
        sound_bell.bell_mode = BellMode::Both;
        assert!(super::is_setting_enabled(SettingKey::BellSound, &sound_bell));
    }

    #[test]
    fn quick_terminal_position_roundtrips_and_defaults_to_top() {
        for pos in [
            QuickTerminalPosition::Top,
            QuickTerminalPosition::Bottom,
            QuickTerminalPosition::Left,
            QuickTerminalPosition::Right,
            QuickTerminalPosition::Center,
        ] {
            assert_eq!(QuickTerminalPosition::parse(pos.as_str()), pos);
        }
        assert_eq!(
            QuickTerminalPosition::parse("unexpected"),
            QuickTerminalPosition::Top
        );
    }

    #[test]
    fn window_vibrancy_mode_roundtrips_and_supports_legacy_fields() {
        use super::WindowVibrancyMode;

        for mode in [
            WindowVibrancyMode::Off,
            WindowVibrancyMode::Chrome,
            WindowVibrancyMode::Whole,
        ] {
            assert_eq!(WindowVibrancyMode::parse(mode.as_str()), mode);
        }
        assert_eq!(
            WindowVibrancyMode::parse("unexpected"),
            WindowVibrancyMode::Chrome
        );

        let mut prefs = TincPrefs::default();
        assert_eq!(prefs.window_vibrancy, WindowVibrancyMode::Chrome);
        assert!(!prefs.to_json_string().contains("windowVibrancy"));

        prefs.window_vibrancy = WindowVibrancyMode::Whole;
        let json = prefs.to_json_string();
        assert!(json.contains("\"windowVibrancy\": \"whole\""));
        assert_eq!(TincPrefs::from_json_str(&json), prefs);

        // 兼容旧版 bool windowVibrancy 与 windowVibrancyScope 字段
        assert_eq!(
            TincPrefs::from_json_str(r#"{ "windowVibrancy": false }"#).window_vibrancy,
            WindowVibrancyMode::Off
        );
        assert_eq!(
            TincPrefs::from_json_str(r#"{ "windowVibrancy": true }"#).window_vibrancy,
            WindowVibrancyMode::Chrome
        );
        assert_eq!(
            TincPrefs::from_json_str(
                r#"{ "windowVibrancy": true, "windowVibrancyScope": "whole" }"#
            )
            .window_vibrancy,
            WindowVibrancyMode::Whole
        );
    }

    #[test]
    fn prefs_roundtrips_hc_guide_and_quick_terminal_fields() {
        let mut prefs = TincPrefs::default();
        assert!(!prefs.hc_guide_dismissed);
        assert_eq!(prefs.quick_terminal_position, QuickTerminalPosition::Top);
        assert_eq!(prefs.quick_terminal_width, 100);
        assert!(prefs.quick_terminal_animate);

        prefs.hc_guide_dismissed = true;
        prefs.quick_terminal_position = QuickTerminalPosition::Right;
        prefs.quick_terminal_width = 55;
        prefs.quick_terminal_animate = false;

        let json = prefs.to_json_string();
        assert!(json.contains("\"hcGuideDismissed\": true"));
        assert!(json.contains("\"quickTerminalPosition\": \"right\""));
        assert!(json.contains("\"quickTerminalWidth\": 55"));
        assert!(json.contains("\"quickTerminalAnimate\": false"));
        // 未偏离默认值的字段不应被写入（稀疏落盘）
        assert!(!json.contains("\"clickToMoveCursor\""));
        assert!(!json.contains("\"windowOpacity\""));
        assert!(!json.contains("\"bellMode\""));

        let parsed = TincPrefs::from_json_str(&json);
        assert_eq!(parsed, prefs);
    }

    #[test]
    fn prefs_roundtrips_sparse_shortcuts_and_legacy_quick_hotkey() {
        // 全部为默认值的 prefs 仅输出空对象 `{}\n`
        let default_json = TincPrefs::default().to_json_string();
        assert_eq!(default_json, "{}\n");
        assert_eq!(TincPrefs::from_json_str(&default_json), TincPrefs::default());

        let mut prefs = TincPrefs::default();
        prefs
            .shortcuts
            .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
        prefs
            .shortcuts
            .insert("pane.splitDown".to_owned(), String::new());
        prefs
            .shortcuts
            .insert("quickTerminal.toggle".to_owned(), "Opt+Space".to_owned());

        let json = prefs.to_json_string();
        assert!(json.contains("\"shortcuts\": {"));
        assert!(json.contains("\"tab.new\": \"Opt+Cmd+T\""));
        assert!(json.contains("\"pane.splitDown\": \"\""));

        let parsed = TincPrefs::from_json_str(&json);
        assert_eq!(parsed.shortcuts, prefs.shortcuts);
        // `quickTerminal.toggle` 命中旧 4 档之一时自动回写 `quick_terminal_hotkey`
        assert_eq!(parsed.quick_terminal_hotkey, super::QuickTerminalHotkey::OptionSpace);

        // 非法非空字符串不应误把旧字段改成 Off，且与 ShortcutMap 保持一致
        let malformed = r#"{ "quickTerminalHotkey": "ctrl_grave", "shortcuts": { "quickTerminal.toggle": "InvalidKey" } }"#;
        let parsed_bad = TincPrefs::from_json_str(malformed);
        assert_eq!(
            parsed_bad.quick_terminal_hotkey,
            super::QuickTerminalHotkey::CtrlGrave
        );
        let map_bad = crate::app::shortcuts::ShortcutMap::from_prefs_for(&parsed_bad, true);
        assert_eq!(
            map_bad.chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal),
            crate::app::shortcuts::KeyChord::parse("Ctrl+`")
        );
    }

    #[test]
    fn merge_tinc_section_preserves_other_sections_comments_and_roundtrips_with_winc_config() {
        use super::prefs::merge_tinc_section;

        let base = "{\n  // 用户注释\n  \"appearance\": {\n    \"theme\": \"dark\"\n  }\n}\n";
        let mut prefs = TincPrefs::default();
        // 全默认且无 tinc 节时无需改写
        assert_eq!(merge_tinc_section(base, &prefs), None);

        // 插入 tinc 节：保留注释与 appearance 节
        prefs.window_opacity = 85;
        prefs
            .shortcuts
            .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
        let inserted = merge_tinc_section(base, &prefs).expect("should insert tinc section");
        assert!(inserted.contains("// 用户注释"));
        assert!(inserted.contains("\"appearance\""));
        assert!(inserted.contains("\"tinc\": {"));
        assert_eq!(TincPrefs::from_config_json_str(&inserted), prefs);

        // 原地更新 tinc 节
        prefs.window_opacity = 90;
        let updated = merge_tinc_section(&inserted, &prefs).expect("should update tinc section");
        assert!(updated.contains("// 用户注释"));
        assert!(updated.contains("\"windowOpacity\": 90"));
        assert_eq!(TincPrefs::from_config_json_str(&updated), prefs);

        // 恢复全默认时自动移除 tinc 节，剩余 JSON 合法且保留原节与注释
        let removed = merge_tinc_section(&updated, &TincPrefs::default())
            .expect("should remove tinc section");
        assert!(removed.contains("// 用户注释"));
        assert!(removed.contains("\"appearance\""));
        assert!(!removed.contains("\"tinc\""));
        assert!(super::prefs::parse_jsonc(&removed).is_some());
        assert_eq!(TincPrefs::from_config_json_str(&removed), TincPrefs::default());

        // 与 winc_config::Config::save_to 交替写入互不覆盖
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");
        let mut cfg = winc_config::Config::default();
        cfg.ui_zoom = Some(110);
        let saved = cfg.save_to(&cfg_path, &winc_config::Config::default()).unwrap();
        prefs.save_to_config(&cfg_path).unwrap();
        let mut cfg2 = saved.config.clone();
        cfg2.terminal_size = Some(15.0);
        cfg2.save_to(&cfg_path, &saved.config).unwrap();
        let final_text = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(TincPrefs::from_config_json_str(&final_text), prefs);
        let (reloaded_cfg, _) = winc_config::Config::parse(&final_text);
        assert_eq!(reloaded_cfg.ui_zoom, Some(110));
        assert_eq!(reloaded_cfg.terminal_size, Some(15.0));

        // 1. 损坏的 JSONC 文件不会被静默清空或覆写
        let broken = "{\n  \"appearance\": { \"theme\": \"dark\" \n";
        assert_eq!(merge_tinc_section(broken, &prefs), None);
        assert_eq!(merge_tinc_section(broken, &TincPrefs::default()), None);

        // 2. 空对象内的注释在插入 tinc 节时完整保留
        let comment_only = "{\n  // 仅含注释\n}\n";
        let with_tinc = merge_tinc_section(comment_only, &prefs).expect("should insert");
        assert!(with_tinc.contains("// 仅含注释"));
        assert_eq!(TincPrefs::from_config_json_str(&with_tinc), prefs);

        // 3. hc 子节与 prefs 交替写入 config.json 互不覆盖，恢复全默认时自动移除
        let mut hc = crate::app::hc::HcConfig {
            backend: crate::app::hc::TerminalBackend::HerdrCore,
            local_keep_alive: crate::app::hc::LocalKeepAlive::All,
            hc_path: Some("/opt/bin/hc".to_owned()),
            env: vec!["TOKEN=secret".to_owned()],
        };
        hc.save_to_config(&cfg_path).unwrap();
        let after_hc = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(TincPrefs::from_config_json_str(&after_hc), prefs);
        assert_eq!(crate::app::hc::HcConfig::from_config_json_str(&after_hc), hc);
        // 含 hc.env 时自动以 0600 私有权限落盘，后续 prefs.save_to_config 也保持 0600 不降级
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        prefs.window_opacity = 80;
        prefs.save_to_config(&cfg_path).unwrap();
        let after_prefs = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(TincPrefs::from_config_json_str(&after_prefs), prefs);
        assert_eq!(crate::app::hc::HcConfig::from_config_json_str(&after_prefs), hc);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // 两者都恢复默认后，tinc 节整体移除
        hc = crate::app::hc::HcConfig::default();
        hc.save_to_config(&cfg_path).unwrap();
        TincPrefs::default().save_to_config(&cfg_path).unwrap();
        let after_reset = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(!after_reset.contains("\"tinc\""));
        assert_eq!(
            crate::app::hc::HcConfig::from_config_json_str(&after_reset),
            crate::app::hc::HcConfig::default()
        );
    }

    #[test]
    fn about_logo_next_delay_throttles_morph_and_sleeps_through_plateaus() {
        use super::{ABOUT_LOGO_INTRO_MS, ABOUT_LOGO_MORPH_INTERVAL, about_logo_next_delay_for};
        use std::time::Duration;

        // 入场期与变形期均按 ~30fps（33ms）节流
        assert_eq!(about_logo_next_delay_for(120.0), ABOUT_LOGO_MORPH_INTERVAL);
        assert_eq!(
            about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 200.0),
            ABOUT_LOGO_MORPH_INTERVAL
        );
        assert_eq!(
            about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 1800.0),
            ABOUT_LOGO_MORPH_INTERVAL
        );
        // 两个 500ms 停顿期直接睡到停顿结束
        assert_eq!(
            about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 1000.0),
            Duration::from_millis(400)
        );
        assert_eq!(
            about_logo_next_delay_for(ABOUT_LOGO_INTRO_MS + 2400.0),
            Duration::from_millis(400)
        );
    }

    #[test]
    fn local_keep_alive_and_herdr_backend_hit_reset_and_prune() {
        use super::{Hit, HitEffect, SettingKey, SettingsUi, apply_hit, is_changed};
        use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};
        use crate::app::settings::TincPrefs;

        let mut ui = SettingsUi::default();
        let mut cfg = winc_config::Config::default();
        let mut hc = HcConfig::default();
        let mut prefs = TincPrefs::default();
        let themes = crate::theme::Themes::built_in();

        assert_eq!(hc.local_keep_alive, LocalKeepAlive::BusyOnly);
        assert_eq!(hc.backend, TerminalBackend::Local);
        assert!(!is_changed(&cfg, &hc, &prefs, SettingKey::LocalKeepAlive));
        assert!(!is_changed(&cfg, &hc, &prefs, SettingKey::TerminalBackend));
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::LocalKeepAlive(LocalKeepAlive::BusyOnly),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::None
        );

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::LocalKeepAlive(LocalKeepAlive::Off),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::HcConfigChanged
        );
        assert_eq!(hc.local_keep_alive, LocalKeepAlive::Off);
        assert!(is_changed(&cfg, &hc, &prefs, SettingKey::LocalKeepAlive));

        // 切换 `herdr-core` 开关与 `local_keep_alive` 正交，不丢失原保活模式。
        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::TerminalBackend,
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::HcConfigChanged
        );
        assert_eq!(hc.backend, TerminalBackend::HerdrCore);
        assert_eq!(hc.local_keep_alive, LocalKeepAlive::Off);
        assert!(is_changed(&cfg, &hc, &prefs, SettingKey::TerminalBackend));

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::LocalKeepAlive(LocalKeepAlive::All),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::HcConfigChanged
        );
        assert_eq!(hc.local_keep_alive, LocalKeepAlive::All);

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::Reset(SettingKey::LocalKeepAlive),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::HcConfigChanged
        );
        assert_eq!(hc.local_keep_alive, LocalKeepAlive::BusyOnly);
        assert_eq!(hc.backend, TerminalBackend::HerdrCore);

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::Reset(SettingKey::TerminalBackend),
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::HcConfigChanged
        );
        assert_eq!(hc.backend, TerminalBackend::Local);

        assert_eq!(
            apply_hit(
                &mut ui,
                Hit::PrunePtyDaemon,
                &mut cfg,
                &mut hc,
                &mut prefs,
                &themes,
            ),
            HitEffect::PrunePtyDaemon
        );
    }
}
