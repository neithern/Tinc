//! Tinc 设置浮层状态与动作（镜像 `winc-app/src/app/settings` 逻辑，只保留终端必要设置项）。
//!
//! 视图绘制位于 `crate::view::settings`；改动即时生效并增量写回 Tinc 独立的 `config.json`。

use std::borrow::Cow;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpui_render::Rect;
use winc_config::{Config, CursorStyle, OptionAsMeta, TerminalRightClick, ThemeChoice};
use winc_i18n::{Locale, LocaleChoice, t};

use crate::i18n::tr;

use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};
use crate::app::terminal::ShellChoice;
use crate::app::terminal::command_words;
use crate::field::TextField;
use crate::menu::{MenuCommand, PopupEntry};
use crate::theme::{CODE_FONT, Themes, UI_FONT};
mod key_impl;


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
                items: &[K::CopyOnSelect, K::Osc52Write, K::BellMode, K::BellSound],
            },
        ];

        const AGENT_SECTIONS: &[SettingSection] = &[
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
                items: &[K::RemoteMdRender, K::RemoteIpcPolicy],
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
    /// SSH 远端主机通过反向 `$TINC_SOCKET` 协作时的默认权限策略。
    RemoteIpcPolicy,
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
pub(crate) const ALL_SETTINGS: [SettingKey; 53] = [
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
    SettingKey::RemoteIpcPolicy,
    SettingKey::DefaultAgent,
    SettingKey::InlineAgentPermissionMode,
    SettingKey::InlineAgentExtraArgs,
    SettingKey::InlineAgentContinue,
    SettingKey::InlineAgentAttachErrorContext,
    SettingKey::AgentNotify,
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
    /// 切换 SSH 远端主机反向 `$TINC_SOCKET` 协作权限策略（关闭 / 只读与通知 / 完全）。
    RemoteIpcPolicy(prefs::RemoteIpcPolicy),
    /// 清空已显式信任的远端主机列表。
    ClearTrustedRemoteHosts,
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
    /// 展开「自定义 Agent」新增内联表单。
    AddCustomAgent,
    /// 删除指定下标的用户自定义 Agent。
    DeleteCustomAgent(usize),
    /// 点击「自定义 Agent」表单的名称输入框。
    CustomAgentNameInput,
    /// 点击「自定义 Agent」表单的启动命令输入框。
    CustomAgentCommandInput,
    /// 提交保存「自定义 Agent」表单。
    CustomAgentSave,
    /// 取消关闭「自定义 Agent」表单。
    CustomAgentCancel,
    /// 切换在普通模式下 `Shift+Enter` 发送 `CSI 13;2u`。
    ShiftEnterNewline,
    /// 打开全局配置文件（`config.json`）。
    OpenConfig,
    /// 「关于」页点击「软件更新」行右侧操作按钮。
    UpdateAction,
    /// 「关于」页点击 Logo 下方版本号查看更新日志。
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
    /// 设置行级 hover 目标（覆盖标题/说明文字，只展示说明 Tooltip，不产生点击副作用）。
    Row(SettingKey),
    /// 卡片主体（吞掉点击避免穿透关闭）。
    Card,
}

/// 是否适合成为设置页键盘导航的焦点项（遮罩/卡片/关闭按钮走 Escape/直接关闭路径）。
pub(crate) const fn is_keyboard_navigable(hit: Hit) -> bool {
    #[cfg(not(target_os = "macos"))]
    if matches!(hit, Hit::WinControl(_)) {
        return false;
    }
    !matches!(hit, Hit::Backdrop | Hit::Card | Hit::Close | Hit::Row(_))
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
            | Hit::Row(_)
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

/// 把设置页可悬停控件映射到其行所属的设置项；用于补齐被单行截断的完整说明 Tooltip。
pub(crate) fn setting_key_for_hit(hit: Hit) -> Option<SettingKey> {
    Some(match hit {
        Hit::Row(key) => key,
        Hit::SettingMenu(key) | Hit::Reset(key) => key,
        Hit::NamedTheme(..) | Hit::ThemeMode(_) => SettingKey::ThemeMode,
        Hit::Zoom(_) => SettingKey::Zoom,
        Hit::UiFontMenu => SettingKey::UiFont,
        Hit::UiSize(_) => SettingKey::UiSize,
        Hit::UiFontWeight(_) => SettingKey::UiFontWeight,
        Hit::TermFontMenu => SettingKey::TermFont,
        Hit::TermSize(_) => SettingKey::TermSize,
        Hit::TermFontWeight(_) => SettingKey::TermFontWeight,
        Hit::CursorBlinking => SettingKey::CursorBlinking,
        Hit::TermLineHeight(_) => SettingKey::TermLineHeight,
        Hit::TermPadding(_) => SettingKey::TermPadding,
        Hit::Scrollback(_) => SettingKey::Scrollback,
        Hit::Contrast(_) => SettingKey::Contrast,
        Hit::DefaultShellMenu => SettingKey::DefaultShell,
        Hit::StartFolderMenu => SettingKey::StartFolder,
        Hit::HcPathInput => SettingKey::HcPath,
        Hit::RightClick(_) => SettingKey::RightClick,
        Hit::CopyOnSelect => SettingKey::CopyOnSelect,
        Hit::ClickToMoveCursor => SettingKey::ClickToMoveCursor,
        Hit::WheelZoom => SettingKey::WheelZoom,
        Hit::BoldBright => SettingKey::BoldBright,
        Hit::ShellIntegration => SettingKey::ShellIntegration,
        Hit::Prompt => SettingKey::Prompt,
        Hit::RestoreSession => SettingKey::RestoreSession,
        Hit::RestoreOutput => SettingKey::RestoreOutput,
        Hit::ConfirmClose => SettingKey::ConfirmClose,
        Hit::CloseOnCleanExit => SettingKey::CloseOnCleanExit,
        Hit::LocalKeepAlive(_) => SettingKey::LocalKeepAlive,
        Hit::TerminalBackend => SettingKey::TerminalBackend,
        Hit::WindowOpacity(_) => SettingKey::WindowOpacity,
        Hit::WindowVibrancy(_) => SettingKey::WindowVibrancy,
        Hit::CursorStyle(_) => SettingKey::CursorStyle,
        Hit::Osc52Write(_) => SettingKey::Osc52Write,
        Hit::InlineAgentPermissionMode(_) => SettingKey::InlineAgentPermissionMode,
        Hit::AgentNotify(_) => SettingKey::AgentNotify,
        Hit::QuickTerminalWidth(_) => SettingKey::QuickTerminalWidth,
        Hit::QuickTerminalHeight(_) => SettingKey::QuickTerminalHeight,
        Hit::QuickTerminalAnimate => SettingKey::QuickTerminalAnimate,
        Hit::QuickTerminalHideOnBlur => SettingKey::QuickTerminalHideOnBlur,
        Hit::InlineAgentEnabled => SettingKey::InlineAgentEnabled,
        Hit::RemoteMdRender => SettingKey::RemoteMdRender,
        Hit::RemoteIpcPolicy(_) => SettingKey::RemoteIpcPolicy,
        Hit::DefaultAgentMenu => SettingKey::DefaultAgent,
        Hit::AgentExtraArgsInput => SettingKey::InlineAgentExtraArgs,
        Hit::InlineAgentContinue => SettingKey::InlineAgentContinue,
        Hit::InlineAgentAttachErrorContext => SettingKey::InlineAgentAttachErrorContext,
        Hit::ShiftEnterNewline => SettingKey::ShiftEnterNewline,
        _ => return None,
    })
}

/// 设置浮层点击结果。
/// 设置页内所有单行文本输入框的统一标识（收口 `Focus`、`HitEffect`、IME、键盘、剪贴板与绘制分发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTextField {
    /// 左侧顶部的设置搜索框。
    Search,
    /// 「集成」页的自定义 `hc` 可执行文件路径输入框。
    HcPath,
    /// 「Agent」页的附加 CLI 参数输入框。
    AgentExtraArgs,
    /// 「Agent」页自定义 Agent 表单名称输入框。
    CustomAgentName,
    /// 「Agent」页自定义 Agent 表单启动命令输入框。
    CustomAgentCommand,
}

impl SettingsTextField {
    /// 对应的设置命中项（供 Tab 从输入框无缝进入键盘导航）。
    pub(crate) const fn hit(self) -> Hit {
        match self {
            Self::Search => Hit::Search,
            Self::HcPath => Hit::HcPathInput,
            Self::AgentExtraArgs => Hit::AgentExtraArgsInput,
            Self::CustomAgentName => Hit::CustomAgentNameInput,
            Self::CustomAgentCommand => Hit::CustomAgentCommandInput,
        }
    }

    /// 是否属于「添加自定义 Agent」内联表单中的字段。
    pub(crate) const fn is_custom_agent_form(self) -> bool {
        matches!(self, Self::CustomAgentName | Self::CustomAgentCommand)
    }
}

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
    /// 点击了「默认 Agent」选择框，需要弹出原生菜单。
    OpenDefaultAgentMenu,
    /// 非 ACP 自定义 Agent 提交后，需在后台执行 `<command> --help` 验证并自动探测参数。
    ProbeCustomAgent,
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
    /// 点击了「关于 → 软件更新」行右侧按钮。
    UpdateAction,
    /// 点击了「关于」页版本号查看更新日志。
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
    CustomAgentProbed {
        generation: u64,
        name: String,
        command: String,
        result: Result<(String, String), String>,
    },
    #[cfg(target_os = "macos")]
    DefaultTerminalToggled(bool),
}

/// 一次 `poll_action()` 消费结果后的 UI 更新摘要。
///
/// `changed` 驱动通知/重绘；`agents_updated` 仅在 `AgentInstalled` 成功刷新
/// `installed_agents` 时为 `true`，调用方据此决定是否标记 Agent 探测完成并广播。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SettingsActionUpdate {
    /// 是否有后台设置操作结果被处理（需要刷新提示与重绘）。
    pub(crate) changed: bool,
    /// 是否由成功的 Agent 安装刷新了 `installed_agents`。
    pub(crate) agents_updated: bool,
    /// 后台 `--help` 探测通过后待写入偏好的自定义 Agent 配置。
    pub(crate) custom_agent_added: Option<prefs::CustomAgentConfig>,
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

/// 设置页「自定义 Agent」内联新增表单状态（位于 `Box<SettingsUi>` 内，不增加 `TincApp` 体积）。
#[derive(Default)]
pub(crate) struct CustomAgentForm {
    /// 表单是否展开。
    pub open: bool,
    /// 展示名称输入框（最多 32 字符）。
    pub name: TextField,
    /// 交互式启动命令输入框。
    pub command: TextField,
    /// 是否正在后台执行 `<command> --help` 验证与参数探测。
    pub probing: bool,
    /// 探测代际号（取消、重置或重新提交时递增，丢弃过期回包）。
    pub probe_gen: u64,
    /// 表单校验或探测失败错误提示（双语）。
    pub error: Option<String>,
}

impl CustomAgentForm {
    pub(crate) fn reset(&mut self) {
        self.open = false;
        self.name.set_text("");
        self.command.set_text("");
        self.probing = false;
        self.probe_gen = self.probe_gen.wrapping_add(1);
        self.error = None;
    }

    pub(crate) fn open_add(&mut self) {
        self.reset();
        self.open = true;
    }

    /// 用户编辑表单文本时清除错误提示；若正处于后台 `--help` 探测中则自动递增代际号取消旧探测。
    pub(crate) fn mark_edited(&mut self) {
        self.error = None;
        if self.probing {
            self.probing = false;
            self.probe_gen = self.probe_gen.wrapping_add(1);
        }
    }
}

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
    /// 「Agent」页自定义 Agent 内联表单状态。
    pub custom_agent_form: CustomAgentForm,
    /// 右侧内容滚动偏移（逻辑像素）。
    pub scroll: f32,
    /// 上次绘制计算出的最大滚动量。
    pub max_scroll: f32,
    /// 下一帧计算出最新 `max_scroll` 后自动滚动到最底部（用于展开底部「添加自定义 Agent」表单）。
    pub scroll_to_bottom: bool,
    /// 鼠标悬停的部件。
    pub hover: Option<Hit>,
    /// 键盘导航当前聚焦的命中目标（用于 Tab/方向键 + Enter 操作设置页）。
    pub keyboard_hit: Option<Hit>,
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
    /// `/usr/local/bin/tinc` 命令行入口当前的安装状态。
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    /// 是否正在等待系统授权完成安装或卸载。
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
            custom_agent_form: CustomAgentForm::default(),
            scroll: 0.0,
            max_scroll: 0.0,
            scroll_to_bottom: false,
            hover: None,
            keyboard_hit: None,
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
    /// 获取指定设置页文本输入框的只读引用（设置页关闭或自定义表单未展开时返回 `None`）。
    pub(crate) fn text_field(&self, field: SettingsTextField) -> Option<&TextField> {
        if !self.open || (field.is_custom_agent_form() && !self.custom_agent_form.open) {
            return None;
        }
        Some(match field {
            SettingsTextField::Search => &self.search,
            SettingsTextField::HcPath => &self.hc_path,
            SettingsTextField::AgentExtraArgs => &self.agent_extra_args,
            SettingsTextField::CustomAgentName => &self.custom_agent_form.name,
            SettingsTextField::CustomAgentCommand => &self.custom_agent_form.command,
        })
    }

    /// 获取指定设置页文本输入框的可变引用（设置页关闭或自定义表单未展开时返回 `None`）。
    pub(crate) fn text_field_mut(&mut self, field: SettingsTextField) -> Option<&mut TextField> {
        if !self.open || (field.is_custom_agent_form() && !self.custom_agent_form.open) {
            return None;
        }
        Some(match field {
            SettingsTextField::Search => &mut self.search,
            SettingsTextField::HcPath => &mut self.hc_path,
            SettingsTextField::AgentExtraArgs => &mut self.agent_extra_args,
            SettingsTextField::CustomAgentName => &mut self.custom_agent_form.name,
            SettingsTextField::CustomAgentCommand => &mut self.custom_agent_form.command,
        })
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
        let _ = crate::worker::run_blocking(move || {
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
        let _ = crate::worker::run_blocking(move || {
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

    /// 在后台线程执行 `<command> --help` 验证自定义 CLI Agent 并探测 `-p` / `--continue`。
    pub(crate) fn spawn_probe_custom_agent(
        &mut self,
        name: String,
        command: String,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        self.custom_agent_form.probing = true;
        self.custom_agent_form.error = None;
        self.custom_agent_form.probe_gen = self.custom_agent_form.probe_gen.wrapping_add(1);
        let generation = self.custom_agent_form.probe_gen;
        let tx = self.action_tx.clone();
        if !crate::worker::run_blocking(move || {
            let result = prefs::probe_custom_agent_cli_help(&command);
            let _ = tx.send(SettingsActionResult::CustomAgentProbed {
                generation,
                name,
                command,
                result,
            });
            wake();
        }) {
            self.custom_agent_form.probing = false;
            self.custom_agent_form.error = Some(
                tr("后台任务队列繁忙，请重试", "Background worker busy, please retry").to_owned(),
            );
        }
    }

    /// 非阻塞消费后台设置操作结果，返回本次的 UI 更新摘要。
    pub(crate) fn poll_action(&mut self) -> SettingsActionUpdate {
        let mut items = Vec::new();
        while let Ok(item) = self.action_rx.try_recv() {
            items.push(item);
        }
        let mut update = SettingsActionUpdate {
            changed: !items.is_empty(),
            agents_updated: false,
            custom_agent_added: None,
        };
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
                            update.agents_updated = true;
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
                SettingsActionResult::CustomAgentProbed {
                    generation,
                    name,
                    command,
                    result,
                } => {
                    if generation != self.custom_agent_form.probe_gen
                        || !self.custom_agent_form.open
                    {
                        continue;
                    }
                    self.custom_agent_form.probing = false;
                    match result {
                        Ok((inline_args, continue_args)) => {
                            self.custom_agent_form.reset();
                            update.custom_agent_added = Some(prefs::CustomAgentConfig {
                                name,
                                command,
                                inline_args,
                                continue_args,
                            });
                        }
                        Err(err) => {
                            self.custom_agent_form.error = Some(err);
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
        update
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
        self.keyboard_hit = None;
        self.scroll_to_bottom = false;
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
    agent_menu_entries, default_agent_menu_entries, default_shell_menu_entries,
    setting_menu_entries, start_folder_menu_entries, term_font_menu_entries, ui_font_menu_entries,
};
pub(crate) use actions::{
    apply_hit, apply_setting_choice, choose_primary_font, format_shell_command, is_changed,
    is_setting_enabled, setting_choice_label, toggle_fallback_font,
};
pub(crate) use prefs::{
    AgentNotifyMode, BellMode, Osc52Policy, QuickTerminalHotkey, QuickTerminalPosition, TincPrefs,
    WindowVibrancyMode,
};

#[cfg(test)]
#[cfg(test)]
mod tests;
