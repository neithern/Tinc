//! Tinc 设置浮层状态与动作（镜像 `winc-app/src/app/settings` 逻辑，只保留终端必要设置项）。
//!
//! 视图绘制位于 `crate::view::settings`；改动即时生效并增量写回 Tinc 独立的 `config.json`。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpui_render::Rect;
use winc_config::{Config, CursorStyle, OptionAsMeta, TerminalRightClick, ThemeChoice};
use winc_i18n::{Locale, LocaleChoice, t};

use crate::i18n::tr;

use crate::app::settings::prefs::LocalKeepAlive;
use crate::app::terminal::ShellChoice;
use crate::app::terminal::command_words;
use crate::field::TextField;
use crate::menu::{MenuCommand, PopupEntry};
use crate::theme::{CODE_FONT, Themes, UI_FONT};
mod key_impl;
mod lifecycle;


/// 界面缩放档位（百分比）。
pub(crate) const ZOOM_STEPS: [u16; 9] = [70, 80, 90, 100, 110, 125, 150, 175, 200];

/// Tinc 界面与终端的默认字重。
pub(crate) const DEFAULT_FONT_WEIGHT: u16 = 450;

/// 界面字重步进值（可调范围为 `Config::FONT_WEIGHT_RANGE`）。
pub(crate) const FONT_WEIGHT_STEP: u16 = 50;

/// 界面字体菜单中直接列出的常用界面字体（与 Winc `COMMON_UI_FONTS` 一致）。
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

    /// 分类页的稳定持久化键名（写入 `state.json` 的 `settingsView.page`）。
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Page::Appearance => "appearance",
            Page::Terminal => "terminal",
            Page::Interaction => "interaction",
            Page::Agent => "agent",
            Page::Integration => "integration",
            Page::Shortcuts => "shortcuts",
            Page::About => "about",
        }
    }

    /// 按持久化键名还原分类页；未知键名返回 `None`。
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|page| page.key() == key)
    }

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

    /// 返回包含指定设置项的分组（按设置项查找，避免自定义页面依赖分组顺序下标）。
    pub(crate) fn section_containing(self, key: SettingKey) -> Option<&'static SettingSection> {
        self.sections()
            .iter()
            .find(|section| section.items.contains(&key))
    }

    /// 返回指定平台下某一设置页的声明式分组结构（零堆分配）。
    pub(crate) const fn sections_for_platform(self, is_macos: bool) -> &'static [SettingSection] {
        use SettingKey as K;

        const UI_ITEMS: &[SettingKey] = &[
            K::Language,
            K::Zoom,
            K::WindowVibrancy,
            K::WindowOpacity,
        ];

        const APPEARANCE_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("界面", "Interface"),
                items: UI_ITEMS,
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
                    K::TerminalFontFeatures,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("光标与色彩", "Cursor & Colors"),
                items: &[
                    K::CursorStyle,
                    K::CursorBlinking,
                    K::TerminalTheme,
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
        const TERMINAL_BEHAVIOR_SECTION: SettingSection = SettingSection {
            title: SectionTitle::Tr("行为", "Behavior"),
            items: &[K::TerminalApplicationPriority],
        };
        const TERMINAL_SECTIONS_MAC: &[SettingSection] = &[
            TERMINAL_SHELL_SECTION,
            TERMINAL_SESSION_SECTION,
            TERMINAL_BEHAVIOR_SECTION,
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
            TERMINAL_BEHAVIOR_SECTION,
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
                items: &[K::CopyOnSelect, K::Osc52Write, K::BellMode, K::BellSound],
            },
        ];

        const AGENT_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("快捷指令", "Inline Commands"),
                items: &[
                    K::InlineAgentEnabled,
                    K::InlineAgentPermissionMode,
                    K::InlineAgentExtraArgs,
                    K::InlineAgentContinue,
                    K::InlineAgentAttachErrorContext,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("状态与提醒", "Status & Alerts"),
                items: &[
                    K::SessionHistory,
                    K::AgentNotify,
                    K::AgentNotifySound,
                ],
            },
            SettingSection {
                title: SectionTitle::Tr("自定义 Agent", "Custom Agents"),
                items: &[K::AgentAutoDetect],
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
        ];

        match self {
            Page::Appearance => APPEARANCE_SECTIONS,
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
            Page::Agent => AGENT_SECTIONS,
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

/// 设置项右侧控件的种类（对齐 Winc `SettingControl`，用于按类分发行绘制）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingControl {
    /// 字体名菜单行。
    Font,
    /// 加减数值步进行。
    Stepper,
    /// 内联分段选择行。
    Segmented,
    /// 开关。
    Switch,
    /// 命令/路径/文本输入行（默认 Shell、启动目录、附加 CLI 参数）。
    Command,
    /// 弹出菜单选择行（当前值 + 上下箭头）。
    Choice,
}

/// 可恢复默认值的设置项标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// 终端配色跟随主题或固定浅/深色。
    TerminalTheme,
    /// 终端行高比例（90%–160%）。
    TermLineHeight,
    /// 终端窗格内边距（0–32 px）。
    TermPadding,
    /// 终端 OpenType 字体特性。
    TerminalFontFeatures,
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
    /// 终端应用优先（快捷键优先交给终端程序）。
    TerminalApplicationPriority,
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
    /// Agent 终端右侧会话历史跳转竖条（不显示 / 可跳转时）。
    SessionHistory,
    /// 自动检测未知本机 Agent 的策略（关闭 / OSC 7501）。
    AgentAutoDetect,
}

/// 全部可搜索与可配置的设置项列表（按展示顺序排列）。
pub(crate) const ALL_SETTINGS: &[SettingKey] = &[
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
    SettingKey::TermFont,
    SettingKey::TermSize,
    SettingKey::TermFontWeight,
    SettingKey::CursorStyle,
    SettingKey::CursorBlinking,
    SettingKey::TerminalTheme,
    SettingKey::TermLineHeight,
    SettingKey::TermPadding,
    SettingKey::TerminalFontFeatures,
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
    SettingKey::TerminalApplicationPriority,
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
    SettingKey::InlineAgentPermissionMode,
    SettingKey::InlineAgentExtraArgs,
    SettingKey::InlineAgentContinue,
    SettingKey::InlineAgentAttachErrorContext,
    SettingKey::SessionHistory,
    SettingKey::AgentNotify,
    SettingKey::AgentAutoDetect,
];

/// 设置浮层内可点击部件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]

pub(crate) enum Hit {
    /// 右上角关闭按钮（`×`）。
    Close,
    /// 非 macOS 独立设置窗口自绘控制按钮（菜单 / 最小化 / 最大化 / 关闭）。
    #[cfg(not(target_os = "macos"))]
    WinControl(crate::linux_chrome::WindowControl),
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
    /// 点击终端字体特性输入框。
    TerminalFontFeaturesInput,
    /// 回滚行数 `-` / `+`。
    Scrollback(bool),
    /// 最低对比度 `-` / `+`。
    Contrast(bool),
    /// 打开默认 Shell 选择菜单。
    DefaultShellMenu,
    /// 打开启动目录选择菜单。
    StartFolderMenu,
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
    /// 终端应用优先开关。
    TerminalApplicationPriority,
    /// 正常退出后自动关闭窗格开关。
    CloseOnCleanExit,
    /// 切换本地后台保活策略（关闭 / 仅活跃 / 全部）。
    LocalKeepAlive(LocalKeepAlive),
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
    /// 切换 Agent 终端右侧会话历史跳转竖条（不显示 / 可跳转时）。
    SessionHistory(bool),
    /// 切换自动检测未知本机 Agent 的策略（关闭 / OSC 7501）。
    AgentAutoDetect(AgentAutoDetectMode),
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
    /// 安装或卸载统一标准位置的 Agent Skill（`~/.agents/skills/tinc/SKILL.md`）。
    ToggleAgentSkill,
    /// 复制内置 MCP Server JSON 配置到剪贴板。
    CopyMcpConfig,
    /// 重命名指定下标的用户自定义 Agent（编辑态下再次点击确认保存）。
    RenameCustomAgent(usize),
    /// 点击「自定义 Agent」行内重命名输入框。
    CustomAgentRenameInput,
    /// 删除指定下标的用户自定义 Agent。
    DeleteCustomAgent(usize),
    /// 切换在普通模式下 `Shift+Enter` 发送 `CSI 13;2u`。
    ShiftEnterNewline,
    /// 打开全局配置文件（`config.json`）。
    OpenConfig,
    /// 「关于」页点击「软件更新」行右侧操作按钮。
    UpdateAction,
    /// 「关于」页点击 Logo 下方版本号查看更新日志。
    ReleaseNotes,
    /// 「关于」页点击「使用手册」行打开产品手册。
    UserGuide,
    /// 「关于」页切换「每日自动检查更新」。
    AutoCheckUpdates,
    /// 点击某条快捷键的按键帽进入录制态。
    RecordShortcut(crate::app::shortcuts::ShortcutAction),
    /// 点击字重步进项数值进入直接编辑态。
    StepperValueInput(SettingKey),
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

impl Hit {
    /// 是否为开关类命中项（切换后播放圆钮滑动动画）。
    pub(crate) const fn is_switch(self) -> bool {
        matches!(
            self,
            Hit::CursorBlinking
                | Hit::ShiftEnterNewline
                | Hit::CopyOnSelect
                | Hit::ClickToMoveCursor
                | Hit::WheelZoom
                | Hit::BoldBright
                | Hit::ShellIntegration
                | Hit::Prompt
                | Hit::RestoreSession
                | Hit::RestoreOutput
                | Hit::ConfirmClose
                | Hit::TerminalApplicationPriority
                | Hit::CloseOnCleanExit
                | Hit::QuickTerminalAnimate
                | Hit::QuickTerminalHideOnBlur
                | Hit::InlineAgentEnabled
                | Hit::InlineAgentContinue
                | Hit::InlineAgentAttachErrorContext
                | Hit::AutoCheckUpdates
        )
    }
}

/// 是否适合成为设置页键盘导航的焦点项（遮罩/卡片/关闭按钮走 Escape/直接关闭路径）。
pub(crate) const fn is_keyboard_navigable(hit: Hit) -> bool {
    #[cfg(not(target_os = "macos"))]
    if matches!(hit, Hit::WinControl(_)) {
        return false;
    }
    !matches!(hit, Hit::Backdrop | Hit::Card | Hit::Close)
}

/// 搜索态下只在这些正文控件间循环，保证 Tab/↑↓ 直接进入搜索结果而不是先经过导航栏。
pub(crate) const fn is_keyboard_result_hit(hit: Hit) -> bool {
    #[cfg(not(target_os = "macos"))]
    if matches!(hit, Hit::WinControl(_)) {
        return false;
    }
    !matches!(
        hit,
        Hit::Backdrop
            | Hit::Card
            | Hit::Close
            | Hit::Search
            | Hit::Page(_)
            | Hit::OpenConfig
    )
}

/// 在固定长度的焦点环里前进一步/后退一步；`None` 表示尚未聚焦任何项。
pub(crate) fn step_keyboard_index(
    current: Option<usize>,
    len: usize,
    forward: bool,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    })
}

/// 设置浮层点击结果。
/// 设置页内所有单行文本输入框的统一标识（收口 `Focus`、`HitEffect`、IME、键盘、剪贴板与绘制分发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTextField {
    /// 左侧顶部的设置搜索框。
    Search,
    /// 「Agent」页的附加 CLI 参数输入框。
    AgentExtraArgs,
    /// 「外观」页的终端 OpenType 字体特性输入框。
    TerminalFontFeatures,
    /// 「Agent」页自定义 Agent 行内重命名输入框。
    CustomAgentRename,
    /// 字重步进项的数值直接编辑输入框。
    StepperValue(SettingKey),
}

impl SettingsTextField {
    /// 对应的设置命中项（供 Tab 从输入框无缝进入键盘导航）。
    pub(crate) const fn hit(self) -> Hit {
        match self {
            Self::Search => Hit::Search,
            Self::AgentExtraArgs => Hit::AgentExtraArgsInput,
            Self::TerminalFontFeatures => Hit::TerminalFontFeaturesInput,
            Self::CustomAgentRename => Hit::CustomAgentRenameInput,
            Self::StepperValue(key) => Hit::StepperValueInput(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitEffect {
    /// 无配置变化。
    None,
    /// 配置已修改，需要保存并广播。
    ConfigChanged,
    /// Tinc 独立偏好已修改，需要写回 `config.json` 的 `"tinc"` 节。
    PrefsChanged,
    /// 聚焦指定的设置页单行文本输入框。
    FocusField(SettingsTextField),
    /// 点击了「界面字体」选择框，需要弹出原生字体菜单。
    OpenUiFontMenu,
    /// 点击了「终端字体」选择框，需要弹出原生字体菜单。
    OpenTermFontMenu,
    /// 点击了「默认 Shell」选择框，需要弹出原生菜单。
    OpenDefaultShellMenu,
    /// 点击了「启动目录」选择框，需要弹出原生菜单。
    OpenStartFolderMenu,
    /// 点击了多选设置下拉框，需要弹出对应原生菜单。
    OpenSettingMenu(SettingKey),
    /// 点击了「设为默认终端 / 恢复系统终端」。
    #[cfg(target_os = "macos")]
    ToggleDefaultTerminal,
    /// 点击了「安装 / 更新 / 卸载 tinc 命令」。
    #[cfg(target_os = "macos")]
    ToggleShellCommand,
    /// 点击了「清理后台会话」清理内置保活守护进程中未附加的会话。
    PrunePtyDaemon,
    /// 点击了「安装 / 卸载」统一标准 Agent Skill。
    ToggleAgentSkill,
    /// 点击了「复制配置」复制 MCP Server JSON 配置。
    CopyMcpConfig,
    /// 点击了「打开」打开全局配置文件 `config.json`。
    OpenConfig,
    /// 点击了「关于 → 软件更新」行右侧按钮。
    UpdateAction,
    /// 点击了「关于」页版本号查看更新日志。
    OpenReleaseNotes,
    /// 点击了「关于」页「使用手册」行。
    OpenUserGuide,
    /// 需要异步刷新「集成」页的 `herdr-core` 与系统集成状态。
    RefreshIntegration { force: bool },
    /// 需要通过统一外壳通道异步检测本机已安装 AI Agent。
    RefreshAgents,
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
    pub pty_daemon_status: Option<tinc_pty::client::DaemonProbeInfo>,
    #[cfg(target_os = "macos")]
    pub default_terminal: bool,
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    pub agent_skill_installed: bool,
    pub clear_notices: bool,
}

/// 设置页异步交互动作结果（避免安装/卸载 Agent Skill 或切换默认终端阻塞主线程）。
pub(crate) enum SettingsActionResult {
    AgentSkillToggled {
        installed: bool,
        result: Result<(), String>,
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

/// 设置开关圆钮与分段选中段滑动动画时长（对齐 Winc `SWITCH_SLIDE` / `VIEW_SLIDE`）。
const SETTING_SLIDE_DURATION: Duration = Duration::from_millis(150);
/// 动画结束后保留终帧的缓冲时长，确保帧调度退出前绘制最终状态。
const SETTING_SLIDE_SETTLE: Duration = Duration::from_millis(20);

/// 分段选择切换时，凸起选中段从 `from` 滑向 `to` 的动画状态。
#[derive(Debug, Clone, Copy)]
struct SegmentSlide {
    key: SettingKey,
    from: usize,
    to: usize,
    started: Instant,
}

/// 按三次缓出曲线（先快后慢）计算滑动进度。
fn slide_ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// 设置搜索框当前查询的匹配结果缓存，避免每帧重复小写化并过滤全部设置项。
pub(crate) struct SettingsSearchCache {
    /// 未小写化的原始（去首尾空白）查询串。
    pub(crate) raw: String,
    /// 生成缓存时的界面语言是否为英文（`SettingKey::spec()` 的标题/说明随语言变化）。
    pub(crate) locale_is_en: bool,
    /// 小写化后的查询串，供快捷键搜索复用。
    pub(crate) lower: String,
    /// 按页面分组的可用匹配设置键（`Shortcuts` 页保留空键列表作为顺序占位）。
    pub(crate) groups: Vec<(Page, Vec<SettingKey>)>,
}

/// 设置浮层状态。
pub(crate) struct SettingsUi {
    /// 是否打开。
    pub open: bool,
    /// 当前选中页面。
    pub page: Page,
    /// 左侧顶部的设置搜索输入框。
    pub search: TextField,
    /// 「Agent」页的附加 CLI 参数输入框（位于 `Box<SettingsUi>` 内，不增加 `TincApp` 内联体积）。
    pub agent_extra_args: TextField,
    /// 「外观」页的终端字体特性输入框。
    pub terminal_font_features: TextField,
    /// 「Agent」页正在行内重命名的自定义 Agent 下标。
    pub custom_agent_rename_idx: Option<usize>,
    /// 「Agent」页自定义 Agent 行内重命名输入框。
    pub custom_agent_rename: TextField,
    /// 右侧内容滚动偏移（逻辑像素）。
    pub scroll: f32,
    /// 上次绘制计算出的最大滚动量。
    pub max_scroll: f32,
    /// 鼠标悬停的部件。
    pub hover: Option<Hit>,
    /// 键盘导航当前聚焦的命中目标（用于 Tab/方向键 + Enter 操作设置页）。
    pub keyboard_hit: Option<Hit>,
    /// 本帧命中列表（由前到后匹配）。
    pub hits: Vec<(Rect, Hit)>,
    /// 搜索框非空时的匹配结果缓存。
    pub search_match_cache: Option<SettingsSearchCache>,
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
    /// `/usr/local/bin/tinc` 命令行入口当前的安装状态。
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    /// 是否正在等待系统授权完成安装或卸载。
    #[cfg(target_os = "macos")]
    pub shell_command_busy: bool,
    /// 最近一次安装或卸载命令行入口的简短提示（文案，是否错误）。
    #[cfg(target_os = "macos")]
    pub shell_command_notice: Option<(String, bool)>,
    /// 内置本地保活守护进程（`tinc pty-daemon`）的最近一次后台探测快照。
    pub pty_daemon_status: Option<tinc_pty::client::DaemonProbeInfo>,
    /// 是否正在后台执行「清理后台会话」。
    pub pty_daemon_pruning: bool,
    /// 最近一次清理内置保活后台会话的反馈提示（文案，是否错误）。
    pub pty_daemon_notice: Option<(String, bool)>,
    /// 本机已检测到的 AI Coding Agent 列表。
    pub installed_agents: Vec<crate::agent::AgentKind>,
    /// 统一标准 Agent Skill（`~/.agents/skills/tinc/SKILL.md`）是否已安装。
    pub agent_skill_installed: bool,
    /// 是否正在后台安装或卸载 Agent Skill。
    pub agent_skill_busy: bool,
    /// 最近一次安装/卸载 Agent Skill 的简短反馈（文案，是否错误）。
    pub agent_skill_notice: Option<(String, bool)>,
    /// MCP Server JSON 配置刚被复制的反馈提示。
    pub mcp_copied: bool,
    /// 后台异步探测结果通道（仅在进入「集成」页或显式刷新时触发）。
    probe_rx: Option<mpsc::Receiver<SettingsProbeResult>>,
    /// 后台设置操作（安装/卸载 Skill、切换默认终端）持久化结果发送端（避免并发点击互相覆盖）。
    action_tx: mpsc::Sender<SettingsActionResult>,
    /// 后台设置操作持久化结果接收端。
    action_rx: mpsc::Receiver<SettingsActionResult>,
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
    /// 刚切换的开关命中项及其动画开始时刻（圆钮滑动与底色渐变）。
    switch_slide: Option<(Hit, Instant)>,
    /// 刚切换的分段选择选中段滑动状态。
    segment_slide: Option<SegmentSlide>,
    /// 上次绘制的各分段设置项选中下标，用于检测切换并启动滑动动画。
    segment_indices: BTreeMap<SettingKey, usize>,
    /// 正在直接编辑的字重步进项（仅 `UiFontWeight` / `TermFontWeight`）。
    pub(crate) stepper_value_key: Option<SettingKey>,
    /// 字重步进数值直接编辑的输入缓冲。
    pub(crate) stepper_value: TextField,
}

impl Default for SettingsUi {
    fn default() -> Self {
        let (action_tx, action_rx) = mpsc::channel();
        Self {
            open: false,
            page: Page::Appearance,
            search: TextField::default(),
            agent_extra_args: TextField::default(),
            terminal_font_features: TextField::default(),
            custom_agent_rename_idx: None,
            custom_agent_rename: TextField::default(),
            scroll: 0.0,
            max_scroll: 0.0,
            hover: None,
            keyboard_hit: None,
            hits: Vec::new(),
            search_match_cache: None,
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
            pty_daemon_status: None,
            pty_daemon_pruning: false,
            pty_daemon_notice: None,
            installed_agents: Vec::new(),
            agent_skill_installed: false,
            agent_skill_busy: false,
            agent_skill_notice: None,
            mcp_copied: false,
            probe_rx: None,
            update_state: crate::app::update::UpdateUiState::default(),
            action_tx,
            action_rx,
            #[cfg(target_os = "macos")]
            toggling_default_terminal: false,
            probe_in_flight: false,
            probe_at: None,
            active_popup_key: None,
            recorder: None,
            switch_slide: None,
            segment_slide: None,
            segment_indices: BTreeMap::new(),
            stepper_value_key: None,
            stepper_value: TextField::default(),
        }
    }
}

/// 后台 PTY 输出触发设置浮层背景快照重捕的最小间隔。
const BACKDROP_PTY_THROTTLE: Duration = Duration::from_millis(300);

impl SettingsUi {
    /// 判断指定设置文本输入框当前是否可用（设置页打开、重命名激活或步进编辑激活）。
    fn field_available(&self, field: SettingsTextField) -> bool {
        self.open
            && !(field == SettingsTextField::CustomAgentRename
                && self.custom_agent_rename_idx.is_none())
            && !matches!(field, SettingsTextField::StepperValue(key)
                if self.stepper_value_key != Some(key))
    }

    /// 获取指定设置页文本输入框的只读引用（设置页关闭或重命名未激活时返回 `None`）。
    pub(crate) fn text_field(&self, field: SettingsTextField) -> Option<&TextField> {
        if !self.field_available(field) {
            return None;
        }
        Some(match field {
            SettingsTextField::Search => &self.search,
            SettingsTextField::AgentExtraArgs => &self.agent_extra_args,
            SettingsTextField::TerminalFontFeatures => &self.terminal_font_features,
            SettingsTextField::CustomAgentRename => &self.custom_agent_rename,
            SettingsTextField::StepperValue(_) => &self.stepper_value,
        })
    }

    /// 获取指定设置页文本输入框的可变引用（设置页关闭或重命名未激活时返回 `None`）。
    pub(crate) fn text_field_mut(&mut self, field: SettingsTextField) -> Option<&mut TextField> {
        if !self.field_available(field) {
            return None;
        }
        Some(match field {
            SettingsTextField::Search => &mut self.search,
            SettingsTextField::AgentExtraArgs => &mut self.agent_extra_args,
            SettingsTextField::TerminalFontFeatures => &mut self.terminal_font_features,
            SettingsTextField::CustomAgentRename => &mut self.custom_agent_rename,
            SettingsTextField::StepperValue(_) => &mut self.stepper_value,
        })
    }

    /// 取消自定义 Agent 行内重命名并清空临时缓冲。
    pub(crate) fn clear_custom_agent_rename(&mut self) {
        self.custom_agent_rename_idx = None;
        self.custom_agent_rename.set_text("");
    }

    /// 结束字重步进数值直接编辑并清空临时缓冲。
    pub(crate) fn clear_stepper_value_edit(&mut self) {
        self.stepper_value_key = None;
        self.stepper_value.set_text("");
    }

    /// 记录一次开关切换，开始圆钮滑动与底色渐变动画。
    pub(crate) fn note_switch_slide(&mut self, hit: Hit) {
        self.switch_slide = Some((hit, Instant::now()));
    }

    /// 返回开关 `hit` 当前的圆钮 `t` 值（0 = 关闭，1 = 开启），切换后按三次缓出滑动。
    pub(crate) fn switch_progress(&self, hit: Hit, on: bool, animations: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        if !animations {
            return target;
        }
        let Some((slide_hit, started)) = self.switch_slide else {
            return target;
        };
        if slide_hit != hit {
            return target;
        }
        let elapsed = started.elapsed();
        if elapsed >= SETTING_SLIDE_DURATION {
            return target;
        }
        let t = slide_ease(
            (elapsed.as_secs_f32() / SETTING_SLIDE_DURATION.as_secs_f32()).clamp(0.0, 1.0),
        );
        let from = 1.0 - target;
        from + (target - from) * t
    }

    /// 观察分段选择项的当前选中下标；若与上次不同则启动选中段滑动动画，
    /// 并返回仍在动画中的 `(起始下标, 缓出进度)`。
    pub(crate) fn segment_slide_progress(
        &mut self,
        key: SettingKey,
        active: Option<usize>,
        animations: bool,
    ) -> Option<(usize, f32)> {
        let active = active?;
        match self.segment_indices.insert(key, active) {
            Some(from) if from != active && animations => {
                self.segment_slide = Some(SegmentSlide {
                    key,
                    from,
                    to: active,
                    started: Instant::now(),
                });
            }
            _ => {}
        }
        if !animations {
            return None;
        }
        let slide = self.segment_slide?;
        if slide.key != key || slide.to != active {
            return None;
        }
        let elapsed = slide.started.elapsed();
        if elapsed >= SETTING_SLIDE_DURATION + SETTING_SLIDE_SETTLE {
            return None;
        }
        let t = slide_ease(
            (elapsed.as_secs_f32() / SETTING_SLIDE_DURATION.as_secs_f32()).clamp(0.0, 1.0),
        );
        Some((slide.from, t))
    }

    /// 是否有设置页滑动动画需要驱动帧刷新（含终帧保留缓冲）。
    pub(crate) fn has_active_animation(&self) -> bool {
        let limit = SETTING_SLIDE_DURATION + SETTING_SLIDE_SETTLE;
        self.switch_slide
            .is_some_and(|(_, started)| started.elapsed() < limit)
            || self
                .segment_slide
                .is_some_and(|slide| slide.started.elapsed() < limit)
    }

    /// 清理已经结束的滑动动画状态，返回是否清除了任何动画。
    pub(crate) fn settle_animations(&mut self) -> bool {
        let limit = SETTING_SLIDE_DURATION + SETTING_SLIDE_SETTLE;
        let mut cleared = false;
        if self
            .switch_slide
            .is_some_and(|(_, started)| started.elapsed() >= limit)
        {
            self.switch_slide = None;
            cleared = true;
        }
        if self
            .segment_slide
            .is_some_and(|slide| slide.started.elapsed() >= limit)
        {
            self.segment_slide = None;
            cleared = true;
        }
        cleared
    }
}

impl SettingsUi {
    /// 返回当前设置界面应当记住的分类页与滚动位置（不记录搜索态临时滚动）。
    pub(crate) fn view_snapshot(&self) -> winc_config::SettingsView {
        let scroll = if self.searching() {
            0.0
        } else {
            self.scroll.max(0.0)
        };
        winc_config::SettingsView {
            page: self.page.key().to_owned(),
            scroll,
            nav_scroll: 0.0,
        }
    }

    /// 恢复上次关闭设置窗口时停留的分类页与滚动位置。
    pub(crate) fn restore_view(&mut self, view: &winc_config::SettingsView) {
        if let Some(page) = Page::from_key(&view.page) {
            self.page = page;
            self.scroll = if view.scroll.is_finite() {
                view.scroll.max(0.0)
            } else {
                0.0
            };
        }
    }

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
        self.keyboard_hit = None;
        self.clear_stepper_value_edit();
        self.switch_slide = None;
        self.segment_slide = None;
        self.segment_indices.clear();
        self.mcp_copied = false;
        if !self.agent_skill_busy {
            self.agent_skill_notice = None;
        }
        self.invalidate_backdrop();
        self.about_logo_at = (self.page == Page::About).then(Instant::now);
    }

    /// 在后台线程异步探测内置保活守护进程与系统集成状态，完成后唤醒主线程。
    ///
    /// `force` 为 `false` 且探测正在进行或结果仍在 TTL 有效期内时直接复用缓存。
    pub(crate) fn spawn_integration_probe(
        &mut self,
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
        let _ = crate::worker::run_blocking(move || {
            let result = SettingsProbeResult {
                pty_daemon_status: tinc_pty::client::DaemonClient::probe_active_info(),
                #[cfg(target_os = "macos")]
                default_terminal: crate::macos::is_default_terminal(),
                #[cfg(target_os = "macos")]
                shell_command_status: crate::shell_command::current_status(),
                agent_skill_installed: crate::agent::is_skill_installed(),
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
            self.pty_daemon_status = res.pty_daemon_status;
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
            self.agent_skill_installed = res.agent_skill_installed;
            if res.clear_notices && !self.agent_skill_busy {
                self.agent_skill_notice = None;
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

    /// 在后台线程安装或卸载统一标准 Agent Skill（`~/.agents/skills/tinc/SKILL.md`）。
    pub(crate) fn spawn_toggle_agent_skill(
        &mut self,
        install: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if self.agent_skill_busy {
            return;
        }
        self.agent_skill_busy = true;
        self.agent_skill_notice = Some((
            if install {
                tr("正在安装…", "Installing…").to_owned()
            } else {
                tr("正在卸载…", "Uninstalling…").to_owned()
            },
            false,
        ));
        let tx = self.action_tx.clone();
        let _ = crate::worker::run_blocking(move || {
            let result = if install {
                crate::agent::install_skill()
            } else {
                crate::agent::uninstall_skill()
            }
            .map(|_| ());
            let installed = crate::agent::is_skill_installed();
            let _ = tx.send(SettingsActionResult::AgentSkillToggled { installed, result });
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
        let _ = crate::worker::run_blocking(move || {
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
        let _ = crate::worker::run_blocking(move || {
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
                SettingsActionResult::AgentSkillToggled { installed, result } => {
                    self.agent_skill_busy = false;
                    self.agent_skill_installed = installed;
                    match result {
                        Ok(()) => {
                            let msg = if installed {
                                tr("已安装 Skill", "Skill installed")
                            } else {
                                tr("已卸载 Skill", "Skill uninstalled")
                            };
                            self.agent_skill_notice = Some((msg.to_owned(), false));
                        }
                        Err(err) => {
                            self.agent_skill_notice = Some((err, true));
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

    /// 关闭设置浮层。
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.hover = None;
        self.keyboard_hit = None;
        self.clear_custom_agent_rename();
        self.clear_stepper_value_edit();
        self.switch_slide = None;
        self.segment_slide = None;
        self.segment_indices.clear();
        self.hits.clear();
        self.search.set_text("");
        self.about_logo_at = None;
        self.invalidate_backdrop();
        crate::view::clear_about_logo_caches();
        if !self.agent_skill_busy {
            self.agent_skill_notice = None;
        }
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
    agent_menu_entries, default_shell_menu_entries, setting_menu_entries,
    start_folder_menu_entries, term_font_menu_entries, ui_font_menu_entries,
};
pub(crate) use actions::{
    apply_hit, apply_setting_choice, choose_primary_font, commit_custom_agent_rename_in,
    format_shell_command, is_changed, is_setting_enabled, setting_choice_label,
    toggle_fallback_font,
};
pub(crate) use prefs::{
    AgentAutoDetectMode, AgentNotifyMode, BellMode, Osc52Policy, QuickTerminalHotkey,
    QuickTerminalPosition, TincPrefs, WindowVibrancyMode,
};

#[cfg(test)]
#[cfg(test)]
mod tests;
