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

use crate::app::hc::{HcConfig, TerminalBackend};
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

/// 设置页分类（macOS 7 页 / 非 macOS 6 页）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// 外观、字体排版与配色主题。
    Appearance,
    /// Shell、启动目录、显示缓冲与会话生命周期。
    Terminal,
    /// 键盘输入、鼠标触控、剪贴板与提示。
    Interaction,
    /// 全局下拉终端（macOS）。
    QuickTerminal,
    /// Shell 集成、`herdr-core` 后端与 AI Agent 集成。
    Integration,
    /// 常用快捷键一览。
    Shortcuts,
    /// 版本与关于信息。
    About,
}

impl Page {
    /// 全部设置分类页（按左侧栏顺序，非 macOS 隐藏下拉终端页）。
    pub(crate) const ALL: &'static [Page] = Self::all_for_platform(cfg!(target_os = "macos"));

    /// 返回指定平台下左侧栏展示的全部设置分类页（零堆分配）。
    pub(crate) const fn all_for_platform(is_macos: bool) -> &'static [Page] {
        if is_macos {
            &[
                Page::Appearance,
                Page::Terminal,
                Page::Interaction,
                Page::QuickTerminal,
                Page::Integration,
                Page::Shortcuts,
                Page::About,
            ]
        } else {
            &[
                Page::Appearance,
                Page::Terminal,
                Page::Interaction,
                Page::Integration,
                Page::Shortcuts,
                Page::About,
            ]
        }
    }

    /// 页面标题。
    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Appearance => tr("外观", "Appearance"),
            Page::Terminal => tr("终端", "Terminal"),
            Page::Interaction => tr("交互", "Interaction"),
            Page::QuickTerminal => tr("下拉终端", "Quick Terminal"),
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

        const TERMINAL_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("Shell 与启动", "Shell & Startup"),
                items: &[K::DefaultShell, K::StartFolder],
            },
            SettingSection {
                title: SectionTitle::Tr("会话与缓冲", "Session & Buffer"),
                items: &[
                    K::Scrollback,
                    K::RestoreSession,
                    K::RestoreOutput,
                    K::ConfirmClose,
                    K::CloseOnCleanExit,
                ],
            },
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
                items: &[K::CopyOnSelect, K::Osc52Write, K::BellMode],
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

        const QUICK_TERMINAL_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Tr("呼出与隐藏", "Show & Hide"),
                items: &[K::QuickTerminalHotkey, K::QuickTerminalHideOnBlur],
            },
            SettingSection {
                title: SectionTitle::Tr("位置与尺寸", "Position & Size"),
                items: &[
                    K::QuickTerminalPosition,
                    K::QuickTerminalWidth,
                    K::QuickTerminalHeight,
                    K::QuickTerminalAnimate,
                ],
            },
        ];

        const INTEGRATION_SECTIONS: &[SettingSection] = &[
            SettingSection {
                title: SectionTitle::Literal("Shell"),
                items: &[K::Prompt, K::ShellIntegration],
            },
            SettingSection {
                title: SectionTitle::Tr("后端", "Backend"),
                items: &[K::TerminalBackend, K::HcShowInHerdr],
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
            Page::Terminal => TERMINAL_SECTIONS,
            Page::Interaction => {
                if is_macos {
                    INTERACTION_SECTIONS_MAC
                } else {
                    INTERACTION_SECTIONS_OTHER
                }
            }
            Page::QuickTerminal => {
                if is_macos {
                    QUICK_TERMINAL_SECTIONS
                } else {
                    &[]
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
    /// 终端后端（内置 PTY 或 herdr-core）。
    TerminalBackend,
    /// 是否将 herdr-core 终端同步显示在 Herdr App 中。
    HcShowInHerdr,
    /// 窗口背景不透明度（40%–100%）。
    WindowOpacity,
    /// macOS 毛玻璃背景（Vibrancy）。
    WindowVibrancy,
    /// 全局下拉终端热键。
    QuickTerminalHotkey,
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
    /// Agent 任务完成或需要关注时的通知方式。
    AgentNotify,
}

/// 全部可搜索与可配置的设置项列表（按展示顺序排列）。
pub(crate) const ALL_SETTINGS: [SettingKey; 43] = [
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
    SettingKey::TerminalBackend,
    SettingKey::HcShowInHerdr,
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
    SettingKey::QuickTerminalHotkey,
    SettingKey::QuickTerminalPosition,
    SettingKey::QuickTerminalWidth,
    SettingKey::QuickTerminalHeight,
    SettingKey::QuickTerminalAnimate,
    SettingKey::QuickTerminalHideOnBlur,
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
                    | Self::QuickTerminalHotkey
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
                Some(t!("settings-ui-zoom-desc")),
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
                Some(t!("settings-terminal-cursor-style-desc")),
                "cursor style block line underline 形状 方块 竖线 下划线",
            ),
            SettingKey::CursorBlinking => (
                Page::Appearance,
                t!("settings-terminal-cursor-blinking"),
                Some(t!("settings-terminal-cursor-blinking-desc")),
                "cursor blinking 闪烁",
            ),
            SettingKey::TermLineHeight => (
                Page::Appearance,
                tr("终端行高", "Terminal Line Height"),
                Some(tr("按默认行高的百分比调节行距", "Scale line height as a percentage of font default")),
                "line height spacing terminal 行高 行距 间距",
            ),
            SettingKey::TermPadding => (
                Page::Appearance,
                tr("窗格内边距", "Pane Padding"),
                Some(tr("终端内容区域四周的留白像素", "Padding around the terminal grid in pixels")),
                "padding margin inset pane 内边距 边距 留白",
            ),
            SettingKey::Scrollback => (
                Page::Terminal,
                tr("回滚行数", "Scrollback Lines"),
                Some(tr("保留的历史输出行数", "History lines kept in buffer")),
                "scrollback history 缓冲 历史 回滚",
            ),
            SettingKey::Contrast => (
                Page::Appearance,
                tr("最低对比度", "Minimum Contrast"),
                Some(tr("自动提高低对比度文字可读性", "Boost low-contrast text")),
                "contrast minimum 保护 对比度 可读性",
            ),
            SettingKey::BoldBright => (
                Page::Appearance,
                tr("粗体显示为亮色", "Bold as Bright"),
                Some(tr("粗体同时使用亮色", "Use bright colors for bold")),
                "bold bright ansi 粗体 亮色",
            ),
            SettingKey::DefaultShell => (
                Page::Terminal,
                t!("settings-terminal-shell"),
                Some(t!("settings-terminal-shell-desc")),
                "shell zsh bash fish 默认 shell 终端",
            ),
            SettingKey::StartFolder => (
                Page::Terminal,
                t!("settings-terminal-start-folder"),
                Some(t!("settings-terminal-start-folder-desc")),
                "start folder cwd directory 启动 目录 工作目录",
            ),
            SettingKey::OptionAsMeta => (
                Page::Interaction,
                t!("settings-terminal-option-as-meta"),
                Some(t!("settings-terminal-option-as-meta-desc")),
                "option alt meta key esc 键 左侧 右侧",
            ),
            SettingKey::ShiftEnterNewline => (
                Page::Interaction,
                tr("Shift+Enter 换行序列", "Shift+Enter Newline Sequence"),
                Some(tr(
                    "在普通模式下发送 CSI 13;2u，便于 Claude Code / Codex 等多行输入",
                    "Send CSI 13;2u outside Kitty mode for multi-line input in Claude Code / Codex",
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
                Some(t!("settings-terminal-copy-on-select-desc")),
                "copy select clipboard 选中即复制 复制 剪贴板",
            ),
            SettingKey::ShellIntegration => (
                Page::Integration,
                t!("settings-terminal-shell-integration"),
                Some(tr("按命令分块并追踪目录", "Command blocks and directory tracking")),
                "shell integration block 命令块 目录 集成",
            ),
            SettingKey::Prompt => (
                Page::Integration,
                tr("提示符", "Prompt"),
                Some(t!("settings-terminal-prompt-desc")),
                "prompt 内置 提示符 tinc",
            ),
            SettingKey::ClickToMoveCursor => (
                Page::Interaction,
                tr("单击移动光标", "Click to Move Cursor"),
                Some(tr("命令行内单击移光标（关闭后可用 ⌥+单击）", "Click prompt to move cursor (⌥+Click when off)")),
                "click cursor move prompt mouse 单击 光标 鼠标 命令行",
            ),
            SettingKey::WheelZoom => (
                Page::Interaction,
                t!("settings-wheel-zoom"),
                Some(if cfg!(target_os = "macos") {
                    tr("按住 ⌘ 滚轮缩放字号", "Hold ⌘ + scroll to zoom")
                } else {
                    tr("按住 Ctrl 滚轮缩放字号", "Hold Ctrl + scroll to zoom")
                }),
                "wheel zoom scroll font size pinch 滚轮 缩放 字号 触控板",
            ),
            SettingKey::RestoreSession => (
                Page::Terminal,
                t!("settings-terminal-restore-session"),
                Some(tr(
                    "启动时恢复上次的窗口、标签页和工作目录",
                    "Restore previous windows, tabs, and working directories on startup",
                )),
                "terminal.restoreSession restore session tabs panes restart startup 恢复 会话 标签 窗格 启动 重启",
            ),
            SettingKey::RestoreOutput => (
                Page::Terminal,
                tr("异常退出后恢复输出", "Restore Output After Crash"),
                Some(tr("仅异常退出后恢复最近输出，正常退出不保存", "Restore recent output only after a crash")),
                "restore output history restart crash 恢复 输出 重启 崩溃 异常 退出 会话",
            ),
            SettingKey::ConfirmClose => (
                Page::Terminal,
                t!("settings-terminal-confirm-close"),
                Some(t!("settings-terminal-confirm-close-desc")),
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
                tr("OSC 52 剪贴板写入", "OSC 52 Clipboard Write"),
                Some(tr(
                    "允许终端程序通过控制序列写入系统剪贴板",
                    "Allow programs to write system clipboard via OSC 52",
                )),
                "osc52 clipboard copy security paste 剪贴板 写入 安全",
            ),
            SettingKey::BellMode => (
                Page::Interaction,
                tr("响铃提醒", "Terminal Bell"),
                Some(tr(
                    "程序输出响铃字符（BEL）时的提示方式",
                    "Feedback when a program sends a BEL character",
                )),
                "bell alert sound flash visual 响铃 铃声 闪烁 提示音",
            ),
            SettingKey::TerminalBackend => (
                Page::Integration,
                tr("终端后端", "Terminal Backend"),
                Some(tr("通过 herdr-core 托管终端，支持保活与远程接入", "Host via herdr-core for persistence & remote access")),
                "backend herdr core hc pty 后端 保活 远程 集成",
            ),
            SettingKey::HcShowInHerdr => (
                Page::Integration,
                tr("在 Herdr 中显示", "Show in Herdr"),
                Some(tr("将新建终端同步显示到 Herdr", "Sync new terminals to Herdr")),
                "herdr space app sync 同步 显示 集成",
            ),
            SettingKey::WindowOpacity => (
                Page::Appearance,
                tr("背景不透明度", "Background Opacity"),
                Some(tr("调节窗口透明程度", "Adjust window transparency")),
                "opacity transparent alpha 透明 不透明度 背景 窗口",
            ),
            SettingKey::WindowVibrancy => (
                Page::Appearance,
                tr("毛玻璃背景", "Background Vibrancy"),
                Some(tr("启用窗口背景模糊", "Enable background blur")),
                "vibrancy blur glass frosted 毛玻璃 模糊 透明 背景 macos",
            ),
            SettingKey::QuickTerminalHotkey => (
                Page::QuickTerminal,
                tr("全局下拉终端热键", "Quick Terminal Hotkey"),
                Some(tr("全局呼出或隐藏下拉终端", "Toggle Quick Terminal globally")),
                "quick terminal quake dropdown hotkey 下拉 终端 全局 热键 快捷键",
            ),
            SettingKey::QuickTerminalPosition => (
                Page::QuickTerminal,
                tr("下拉终端位置", "Quick Terminal Position"),
                Some(tr("选择停靠屏幕边缘或居中弹出", "Dock edge or center placement on screen")),
                "quick terminal position dock edge top bottom left right center 下拉 终端 位置 顶部 底部 左侧 右侧 居中",
            ),
            SettingKey::QuickTerminalWidth => (
                Page::QuickTerminal,
                tr("下拉终端宽度", "Quick Terminal Width"),
                Some(tr("展开时占屏幕宽度的比例", "Expanded width as screen percentage")),
                "quick terminal width size 下拉 终端 宽度 比例",
            ),
            SettingKey::QuickTerminalHeight => (
                Page::QuickTerminal,
                tr("下拉终端高度", "Quick Terminal Height"),
                Some(tr("展开时占屏幕高度的比例", "Expanded height as screen percentage")),
                "quick terminal height size 下拉 终端 高度 比例",
            ),
            SettingKey::QuickTerminalAnimate => (
                Page::QuickTerminal,
                tr("下拉终端动画", "Quick Terminal Animation"),
                Some(tr("呼出时播放滑入或淡入过渡动画", "Play slide or fade transition when showing")),
                "quick terminal animate animation slide fade 下拉 终端 动画 滑入 淡入",
            ),
            SettingKey::QuickTerminalHideOnBlur => (
                Page::QuickTerminal,
                tr("失焦自动隐藏", "Hide on Blur"),
                Some(tr("切换窗口时自动收起并保持会话", "Auto-hide on focus loss, keep sessions alive")),
                "quick terminal blur hide focus 下拉 终端 失焦 自动 隐藏",
            ),
            SettingKey::AgentNotify => (
                Page::Integration,
                tr("Agent 通知", "Agent Notifications"),
                Some(tr("Agent 完成、出错或等待确认时提醒", "Alert on Agent done, error, or input")),
                "agent notify notification sound alert 通知 提醒 提示音 系统通知 不通知",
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
    /// 切换终端后端（内置 PTY 或 herdr-core）。
    TerminalBackend(TerminalBackend),
    /// 切换是否在 Herdr App 中显示。
    HcShowInHerdr,
    /// 调节窗口背景不透明度 `-` / `+`。
    WindowOpacity(bool),
    /// 切换 macOS 毛玻璃背景。
    WindowVibrancy,
    /// 调节下拉终端宽度 `-` / `+`。
    QuickTerminalWidth(bool),
    /// 调节下拉终端高度 `-` / `+`。
    QuickTerminalHeight(bool),
    /// 切换下拉终端展开过渡动画。
    QuickTerminalAnimate,
    /// 切换下拉终端失焦自动隐藏。
    QuickTerminalHideOnBlur,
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
    InstallAgent(crate::agent_setup::AgentKind),
    /// 重新检测本机已安装的 AI Agent 及其集成状态。
    RefreshAgents,
    /// 复制内置 MCP Server JSON 配置到剪贴板。
    CopyMcpConfig,
    /// 复制远程 SSH/tmux Hooks 一键安装脚本到剪贴板。
    CopyRemoteHooks,
    /// 切换在普通模式下 `Shift+Enter` 发送 `CSI 13;2u`。
    ShiftEnterNewline,
    /// 打开全局配置文件（`config.json`）。
    OpenConfig,
    /// 「关于」页点击版本号触发检查更新。
    CheckUpdates,
    /// 「关于」页点击「软件更新」行右侧操作按钮。
    UpdateAction,
    /// 「关于」页切换「每日自动检查更新」。
    AutoCheckUpdates,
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
    /// `herdr-core` 独立配置已修改，需要写回 `hc.json`。
    HcConfigChanged,
    /// Tinc 独立偏好已修改，需要写回 `prefs.json`。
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
    /// 点击了「一键配置 / 更新配置」安装指定 AI Agent 集成。
    InstallAgent(crate::agent_setup::AgentKind),
    /// 点击了「复制配置」复制 MCP Server JSON 配置。
    CopyMcpConfig,
    /// 点击了「复制脚本」复制远程 Hooks 安装脚本。
    CopyRemoteHooks,
    /// 点击了「打开」打开全局配置文件 `config.json`。
    OpenConfig,
    /// 点击了版本号，需要在主窗口触发检查更新。
    CheckUpdates,
    /// 点击了「关于 → 软件更新」行右侧按钮。
    UpdateAction,
    /// 需要异步刷新「集成」页的 `herdr-core`、系统集成与 AI Agent 状态。
    RefreshIntegration { force: bool },
}

/// 设置「集成」页后台探测的结果快照（避免在 UI 线程同步阻塞文件系统 / PATH / `LaunchServices`）。
pub(crate) struct SettingsProbeResult {
    pub hc_bin_path: Option<String>,
    pub installed_agents: Vec<(crate::agent_setup::AgentKind, crate::agent_setup::AgentStatus)>,
    #[cfg(target_os = "macos")]
    pub default_terminal: bool,
    #[cfg(target_os = "macos")]
    pub shell_command_status: crate::shell_command::InstallStatus,
    pub clear_notices: bool,
}

/// 设置页异步交互动作结果（避免安装 Agent Hooks/Skill 或切换默认终端阻塞主线程）。
pub(crate) enum SettingsActionResult {
    AgentInstalled {
        kind: crate::agent_setup::AgentKind,
        result: Result<(), String>,
        installed_agents: Vec<(crate::agent_setup::AgentKind, crate::agent_setup::AgentStatus)>,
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
    /// 本机已检测到的 AI Coding Agent（Claude / Codex / Antigravity / OpenCode）及其本地集成状态。
    pub installed_agents: Vec<(crate::agent_setup::AgentKind, crate::agent_setup::AgentStatus)>,
    /// 最近一次点击安装某个 AI Agent 的简短反馈（目标 Agent，文案，是否错误）。
    pub agent_notice: Option<(crate::agent_setup::AgentKind, String, bool)>,
    /// MCP Server JSON 配置刚被复制的反馈提示。
    pub mcp_copied: bool,
    /// 远程 Agent Hooks 安装脚本刚被复制的反馈提示。
    pub remote_hooks_copied: bool,
    /// 后台异步探测结果通道（仅在进入「集成」页或显式刷新时触发）。
    probe_rx: Option<mpsc::Receiver<SettingsProbeResult>>,
    /// 后台设置操作（安装 Agent、切换默认终端）持久化结果发送端（避免并发点击互相覆盖）。
    action_tx: mpsc::Sender<SettingsActionResult>,
    /// 后台设置操作持久化结果接收端。
    action_rx: mpsc::Receiver<SettingsActionResult>,
    /// 正在执行「一键配置」的 AI Agent 集合（防止重复并发触发）。
    pub installing_agents: std::collections::HashSet<crate::agent_setup::AgentKind>,
    /// 是否正在后台切换系统默认终端。
    #[cfg(target_os = "macos")]
    pub toggling_default_terminal: bool,
    /// 是否正在后台探测系统集成与 AI Agent 状态。
    pub probe_in_flight: bool,
    /// 最近一次后台探测完成时刻（用于 `TTL` 缓存）。
    probe_at: Option<Instant>,
    /// 当前弹出的通用设置项下拉菜单所属的设置项。
    pub active_popup_key: Option<SettingKey>,
}

impl Default for SettingsUi {
    fn default() -> Self {
        let (action_tx, action_rx) = mpsc::channel();
        Self {
            open: false,
            page: Page::Appearance,
            search: TextField::default(),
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
            installed_agents: Vec::new(),
            agent_notice: None,
            mcp_copied: false,
            remote_hooks_copied: false,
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
                    installed_agents: crate::agent_setup::detect_installed_agents(),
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
            self.installed_agents = res.installed_agents;
            if res.clear_notices && !self.hc_installing {
                self.hc_install_notice = None;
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
        kind: crate::agent_setup::AgentKind,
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
                let result = crate::agent_setup::install_all_for(kind).map(|_| ());
                let installed_agents = if result.is_ok() {
                    crate::agent_setup::detect_installed_agents()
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
        self.remote_hooks_copied = false;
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
        }
    }

    /// 序列化为 `prefs.json` 文本。
    pub(crate) fn to_json_string(&self) -> String {
        format!(
            "{{\n  \"clickToMoveCursor\": {},\n  \"windowOpacity\": {},\n  \"windowVibrancy\": {},\n  \"quickTerminalHotkey\": \"{}\",\n  \"quickTerminalPosition\": \"{}\",\n  \"quickTerminalWidth\": {},\n  \"quickTerminalHeight\": {},\n  \"quickTerminalAnimate\": {},\n  \"quickTerminalHideOnBlur\": {},\n  \"agentNotify\": \"{}\",\n  \"osc52Write\": \"{}\",\n  \"bellMode\": \"{}\",\n  \"closeOnCleanExit\": {},\n  \"shiftEnterNewline\": {},\n  \"terminalLineHeight\": {},\n  \"terminalPadding\": {},\n  \"autoCheckUpdates\": {},\n  \"lastUpdateCheck\": {},\n  \"hcGuideDismissed\": {}\n}}\n",
            self.click_to_move_cursor,
            self.window_opacity,
            self.window_vibrancy,
            self.quick_terminal_hotkey.as_str(),
            self.quick_terminal_position.as_str(),
            self.quick_terminal_width,
            self.quick_terminal_height,
            self.quick_terminal_animate,
            self.quick_terminal_hide_on_blur,
            self.agent_notify.as_str(),
            self.osc52_write.as_str(),
            self.bell_mode.as_str(),
            self.close_on_clean_exit,
            self.shift_enter_newline,
            self.terminal_line_height,
            self.terminal_padding,
            self.auto_check_updates,
            self.last_update_check_secs,
            self.hc_guide_dismissed,
        )
    }

    /// 将当前偏好异步写回 `prefs.json`（由后台单写者线程合并落盘）。
    pub(crate) fn save(&self) {
        let Some(path) = crate::paths::prefs_path() else {
            return;
        };
        crate::paths::enqueue_write_atomic(path, self.to_json_string(), false);
    }
}

/// 判断某项设置是否偏离默认值（用于显示「恢复默认」链接）。
pub(crate) fn is_changed(
    config: &Config,
    hc: &HcConfig,
    prefs: &TincPrefs,
    key: SettingKey,
) -> bool {
    match key {
        SettingKey::Language => config.language.is_some_and(|v| v != LocaleChoice::Auto),
        SettingKey::ThemeMode => config.theme.is_some_and(|v| v != ThemeChoice::Auto),
        SettingKey::Zoom => config.ui_zoom.is_some_and(|v| v != 100),
        SettingKey::UiFont => config.ui_font.is_some(),
        SettingKey::UiSize => config
            .ui_size
            .is_some_and(|v| (v - UI_FONT).abs() > 0.01),
        SettingKey::UiFontWeight => config
            .ui_font_weight
            .is_some_and(|v| v != DEFAULT_FONT_WEIGHT),
        SettingKey::TermFont => config.terminal_font.is_some(),
        SettingKey::TermSize => config
            .terminal_size
            .is_some_and(|v| (v - CODE_FONT).abs() > 0.01),
        SettingKey::TermFontWeight => config
            .terminal_font_weight
            .is_some_and(|v| v != DEFAULT_FONT_WEIGHT),
        SettingKey::CursorStyle => config
            .terminal_cursor_style
            .is_some_and(|v| v != CursorStyle::Block),
        SettingKey::CursorBlinking => config.terminal_cursor_blinking == Some(false),
        SettingKey::TermLineHeight => prefs.terminal_line_height != 100,
        SettingKey::TermPadding => prefs.terminal_padding != 8,
        SettingKey::Scrollback => config.terminal_scrollback.is_some_and(|v| v != 10_000),
        SettingKey::Contrast => config
            .terminal_minimum_contrast
            .is_some_and(|v| (v - 3.0).abs() > 0.01),
        SettingKey::DefaultShell => config
            .terminal_shell
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        SettingKey::StartFolder => config
            .terminal_start_folder
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        SettingKey::OptionAsMeta => config
            .option_as_meta
            .is_some_and(|v| v != OptionAsMeta::Left),
        SettingKey::ShiftEnterNewline => prefs.shift_enter_newline,
        SettingKey::RightClick => config
            .terminal_right_click
            .is_some_and(|v| v != TerminalRightClick::Menu),
        SettingKey::CopyOnSelect => config.terminal_copy_on_select == Some(true),
        SettingKey::ClickToMoveCursor => !prefs.click_to_move_cursor,
        SettingKey::WheelZoom => config.wheel_zoom == Some(false),
        SettingKey::BoldBright => config.terminal_bold_is_bright == Some(true),
        SettingKey::ShellIntegration => config.terminal_shell_integration == Some(false),
        SettingKey::Prompt => config.terminal_prompt == Some(false),
        SettingKey::RestoreSession => config.terminal_restore_session == Some(false),
        SettingKey::RestoreOutput => config.terminal_restore_output == Some(false),
        SettingKey::ConfirmClose => config.terminal_confirm_close == Some(false),
        SettingKey::CloseOnCleanExit => !prefs.close_on_clean_exit,
        SettingKey::Osc52Write => prefs.osc52_write != Osc52Policy::Ask,
        SettingKey::BellMode => prefs.bell_mode != BellMode::Visual,
        SettingKey::TerminalBackend => hc.backend != TerminalBackend::Local,
        SettingKey::HcShowInHerdr => !hc.show_in_herdr,
        SettingKey::WindowOpacity => prefs.window_opacity != 75,
        SettingKey::WindowVibrancy => !prefs.window_vibrancy,
        SettingKey::QuickTerminalHotkey => {
            prefs.quick_terminal_hotkey != QuickTerminalHotkey::platform_default()
        }
        SettingKey::QuickTerminalPosition => {
            prefs.quick_terminal_position != QuickTerminalPosition::Top
        }
        SettingKey::QuickTerminalWidth => prefs.quick_terminal_width != 100,
        SettingKey::QuickTerminalHeight => prefs.quick_terminal_height != 45,
        SettingKey::QuickTerminalAnimate => !prefs.quick_terminal_animate,
        SettingKey::QuickTerminalHideOnBlur => !prefs.quick_terminal_hide_on_blur,
        SettingKey::AgentNotify => prefs.agent_notify != AgentNotifyMode::Sound,
    }
}

/// 按 [`FONT_WEIGHT_STEP`]（50）步进字重并限制在 [`Config::FONT_WEIGHT_RANGE`] 内。
fn step_weight(current: u16, up: bool) -> u16 {
    let min = *Config::FONT_WEIGHT_RANGE.start() as u16;
    let max = *Config::FONT_WEIGHT_RANGE.end() as u16;
    let rem = current % FONT_WEIGHT_STEP;
    let next = if up {
        current.saturating_add(FONT_WEIGHT_STEP - rem)
    } else if rem == 0 {
        current.saturating_sub(FONT_WEIGHT_STEP)
    } else {
        current - rem
    };
    next.clamp(min, max)
}

/// 应用设置点击动作，返回结果供 `TincApp` 同步配置或焦点。
pub(crate) fn apply_hit(
    ui: &mut SettingsUi,
    hit: Hit,
    config: &mut Config,
    hc: &mut HcConfig,
    prefs: &mut TincPrefs,
    themes: &Themes,
) -> HitEffect {
    match hit {
        Hit::Close | Hit::Backdrop => {
            ui.close();
            HitEffect::None
        }
        Hit::Search => HitEffect::FocusSearch,
        Hit::Page(page) => {
            let was_searching = ui.searching();
            ui.search.set_text("");
            if ui.page != page || was_searching {
                ui.page = page;
                ui.scroll = 0.0;
                ui.about_logo_at = (page == Page::About).then(Instant::now);
                if page == Page::Integration {
                    ui.agent_notice = None;
                    ui.mcp_copied = false;
                    ui.remote_hooks_copied = false;
                    return HitEffect::RefreshIntegration { force: false };
                }
            }
            HitEffect::None
        }
        Hit::SettingMenu(key) => HitEffect::OpenSettingMenu(key),
        Hit::NamedTheme(dark, idx) => {
            if let Some(entry) = themes.list(dark).get(idx) {
                if dark {
                    config.dark_theme = Some(entry.id.to_string());
                } else {
                    config.light_theme = Some(entry.id.to_string());
                }
                HitEffect::ConfigChanged
            } else {
                HitEffect::None
            }
        }
        Hit::Zoom(inc) => {
            let cur = config.ui_zoom.unwrap_or(100);
            let idx = ZOOM_STEPS
                .iter()
                .position(|&z| z >= cur)
                .unwrap_or(ZOOM_STEPS.len() - 1);
            let next = if inc {
                (idx + 1).min(ZOOM_STEPS.len() - 1)
            } else {
                idx.saturating_sub(1)
            };
            let zoom = ZOOM_STEPS[next];
            config.ui_zoom = (zoom != 100).then_some(zoom);
            HitEffect::ConfigChanged
        }
        Hit::UiFontMenu => HitEffect::OpenUiFontMenu,
        Hit::UiSize(inc) => {
            let cur = config.ui_size.unwrap_or(UI_FONT);
            let range = Config::UI_SIZE_RANGE;
            let next = (if inc { cur + 1.0 } else { cur - 1.0 }).clamp(*range.start(), *range.end());
            config.ui_size = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::UiFontWeight(inc) => {
            let cur = config.ui_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let next = step_weight(cur, inc);
            config.ui_font_weight = (next != DEFAULT_FONT_WEIGHT).then_some(next);
            HitEffect::ConfigChanged
        }
        Hit::TermFontMenu => HitEffect::OpenTermFontMenu,
        Hit::TermSize(inc) => {
            let cur = config.terminal_size.unwrap_or(CODE_FONT);
            let next = if inc {
                (cur + 1.0).min(32.0)
            } else {
                (cur - 1.0).max(8.0)
            };
            config.terminal_size = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::TermFontWeight(inc) => {
            let cur = config.terminal_font_weight.unwrap_or(DEFAULT_FONT_WEIGHT);
            let next = step_weight(cur, inc);
            config.terminal_font_weight = (next != DEFAULT_FONT_WEIGHT).then_some(next);
            HitEffect::ConfigChanged
        }
        Hit::CursorBlinking => {
            let on = config.terminal_cursor_blinking != Some(false);
            config.terminal_cursor_blinking = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::TermLineHeight(inc) => {
            let cur = prefs.terminal_line_height;
            prefs.terminal_line_height = if inc {
                cur.saturating_add(5).min(160)
            } else {
                cur.saturating_sub(5).max(90)
            };
            HitEffect::PrefsChanged
        }
        Hit::TermPadding(inc) => {
            let cur = prefs.terminal_padding;
            prefs.terminal_padding = if inc {
                cur.saturating_add(2).min(32)
            } else {
                cur.saturating_sub(2)
            };
            HitEffect::PrefsChanged
        }
        Hit::Scrollback(inc) => {
            let cur = config.terminal_scrollback.unwrap_or(10_000);
            let next = if inc {
                cur.saturating_add(5_000).min(100_000)
            } else {
                cur.saturating_sub(5_000).max(1_000)
            };
            config.terminal_scrollback = Some(next);
            HitEffect::ConfigChanged
        }
        Hit::Contrast(inc) => {
            let cur = config.terminal_minimum_contrast.unwrap_or(3.0);
            let next = if inc {
                (cur + 0.5).min(7.0)
            } else {
                (cur - 0.5).max(0.0)
            };
            config.terminal_minimum_contrast = Some((next * 10.0).round() / 10.0);
            HitEffect::ConfigChanged
        }
        Hit::DefaultShellMenu => HitEffect::OpenDefaultShellMenu,
        Hit::StartFolderMenu => HitEffect::OpenStartFolderMenu,
        Hit::RightClick(choice) => {
            config.terminal_right_click = (choice != TerminalRightClick::Menu).then_some(choice);
            HitEffect::ConfigChanged
        }
        Hit::CopyOnSelect => {
            config.terminal_copy_on_select = Some(config.terminal_copy_on_select != Some(true));
            HitEffect::ConfigChanged
        }
        Hit::ClickToMoveCursor => {
            prefs.click_to_move_cursor = !prefs.click_to_move_cursor;
            HitEffect::PrefsChanged
        }
        Hit::WheelZoom => {
            let on = config.wheel_zoom != Some(false);
            config.wheel_zoom = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::BoldBright => {
            config.terminal_bold_is_bright = Some(config.terminal_bold_is_bright != Some(true));
            HitEffect::ConfigChanged
        }
        Hit::ShellIntegration => {
            let on = config.terminal_shell_integration != Some(false);
            config.terminal_shell_integration = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::Prompt => {
            let on = config.terminal_prompt != Some(false);
            config.terminal_prompt = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::RestoreSession => {
            let on = config.terminal_restore_session != Some(false);
            config.terminal_restore_session = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::RestoreOutput => {
            let on = config.terminal_restore_output != Some(false);
            config.terminal_restore_output = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::ConfirmClose => {
            let on = config.terminal_confirm_close != Some(false);
            config.terminal_confirm_close = Some(!on);
            HitEffect::ConfigChanged
        }
        Hit::CloseOnCleanExit => {
            prefs.close_on_clean_exit = !prefs.close_on_clean_exit;
            HitEffect::PrefsChanged
        }
        Hit::TerminalBackend(choice) => {
            hc.backend = choice;
            HitEffect::HcConfigChanged
        }
        Hit::HcShowInHerdr => {
            hc.show_in_herdr = !hc.show_in_herdr;
            HitEffect::HcConfigChanged
        }
        Hit::WindowOpacity(inc) => {
            let cur = prefs.window_opacity;
            prefs.window_opacity = if inc {
                cur.saturating_add(5).min(100)
            } else {
                cur.saturating_sub(5).max(40)
            };
            HitEffect::PrefsChanged
        }
        Hit::WindowVibrancy => {
            prefs.window_vibrancy = !prefs.window_vibrancy;
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalWidth(inc) => {
            let cur = prefs.quick_terminal_width;
            prefs.quick_terminal_width = if inc {
                cur.saturating_add(5).min(100)
            } else {
                cur.saturating_sub(5).max(30)
            };
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalHeight(inc) => {
            let cur = prefs.quick_terminal_height;
            prefs.quick_terminal_height = if inc {
                cur.saturating_add(5).min(80)
            } else {
                cur.saturating_sub(5).max(30)
            };
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalAnimate => {
            prefs.quick_terminal_animate = !prefs.quick_terminal_animate;
            HitEffect::PrefsChanged
        }
        Hit::QuickTerminalHideOnBlur => {
            prefs.quick_terminal_hide_on_blur = !prefs.quick_terminal_hide_on_blur;
            HitEffect::PrefsChanged
        }
        Hit::Reset(key) => {
            match key {
                SettingKey::Language => config.language = None,
                SettingKey::ThemeMode => config.theme = None,
                SettingKey::Zoom => config.ui_zoom = None,
                SettingKey::UiFont => config.ui_font = None,
                SettingKey::UiSize => config.ui_size = None,
                SettingKey::UiFontWeight => config.ui_font_weight = None,
                SettingKey::TermFont => config.terminal_font = None,
                SettingKey::TermSize => config.terminal_size = None,
                SettingKey::TermFontWeight => config.terminal_font_weight = None,
                SettingKey::CursorStyle => config.terminal_cursor_style = None,
                SettingKey::CursorBlinking => config.terminal_cursor_blinking = None,
                SettingKey::TermLineHeight => {
                    prefs.terminal_line_height = 100;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::TermPadding => {
                    prefs.terminal_padding = 8;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::Scrollback => config.terminal_scrollback = None,
                SettingKey::Contrast => config.terminal_minimum_contrast = None,
                SettingKey::DefaultShell => config.terminal_shell = None,
                SettingKey::StartFolder => config.terminal_start_folder = None,
                SettingKey::OptionAsMeta => config.option_as_meta = None,
                SettingKey::ShiftEnterNewline => {
                    prefs.shift_enter_newline = false;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::RightClick => config.terminal_right_click = None,
                SettingKey::CopyOnSelect => config.terminal_copy_on_select = None,
                SettingKey::ClickToMoveCursor => {
                    prefs.click_to_move_cursor = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::WheelZoom => config.wheel_zoom = None,
                SettingKey::BoldBright => config.terminal_bold_is_bright = None,
                SettingKey::ShellIntegration => config.terminal_shell_integration = None,
                SettingKey::Prompt => config.terminal_prompt = None,
                SettingKey::RestoreSession => config.terminal_restore_session = None,
                SettingKey::RestoreOutput => config.terminal_restore_output = None,
                SettingKey::ConfirmClose => config.terminal_confirm_close = None,
                SettingKey::CloseOnCleanExit => {
                    prefs.close_on_clean_exit = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::Osc52Write => {
                    prefs.osc52_write = Osc52Policy::Ask;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::BellMode => {
                    prefs.bell_mode = BellMode::Visual;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::TerminalBackend => {
                    hc.backend = TerminalBackend::Local;
                    return HitEffect::HcConfigChanged;
                }
                SettingKey::HcShowInHerdr => {
                    hc.show_in_herdr = true;
                    return HitEffect::HcConfigChanged;
                }
                SettingKey::WindowOpacity => {
                    prefs.window_opacity = 75;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::WindowVibrancy => {
                    prefs.window_vibrancy = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalHotkey => {
                    prefs.quick_terminal_hotkey = QuickTerminalHotkey::platform_default();
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalPosition => {
                    prefs.quick_terminal_position = QuickTerminalPosition::Top;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalWidth => {
                    prefs.quick_terminal_width = 100;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalHeight => {
                    prefs.quick_terminal_height = 45;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalAnimate => {
                    prefs.quick_terminal_animate = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::QuickTerminalHideOnBlur => {
                    prefs.quick_terminal_hide_on_blur = true;
                    return HitEffect::PrefsChanged;
                }
                SettingKey::AgentNotify => {
                    prefs.agent_notify = AgentNotifyMode::Sound;
                    return HitEffect::PrefsChanged;
                }
            }
            HitEffect::ConfigChanged
        }
        #[cfg(target_os = "macos")]
        Hit::ToggleDefaultTerminal => HitEffect::ToggleDefaultTerminal,
        #[cfg(target_os = "macos")]
        Hit::ToggleShellCommand => HitEffect::ToggleShellCommand,
        Hit::InstallHerdrCore => HitEffect::InstallHerdrCore,
        Hit::InstallAgent(kind) => HitEffect::InstallAgent(kind),
        Hit::RefreshAgents => {
            ui.agent_notice = None;
            HitEffect::RefreshIntegration { force: true }
        }
        Hit::CopyMcpConfig => {
            ui.mcp_copied = true;
            HitEffect::CopyMcpConfig
        }
        Hit::CopyRemoteHooks => {
            ui.remote_hooks_copied = true;
            HitEffect::CopyRemoteHooks
        }
        Hit::ShiftEnterNewline => {
            prefs.shift_enter_newline = !prefs.shift_enter_newline;
            HitEffect::PrefsChanged
        }
        Hit::OpenConfig => HitEffect::OpenConfig,
        Hit::CheckUpdates => HitEffect::CheckUpdates,
        Hit::UpdateAction => HitEffect::UpdateAction,
        Hit::AutoCheckUpdates => {
            prefs.auto_check_updates = !prefs.auto_check_updates;
            HitEffect::PrefsChanged
        }
        Hit::Card => HitEffect::None,
    }
}

/// 构造「界面字体」原生弹出菜单（对齐 Winc `font_menu(Setting::UiFont, current)`）。
#[cfg(target_os = "macos")]
pub(crate) fn ui_font_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    font_menu_entries(
        current,
        COMMON_UI_FONTS,
        false,
        MenuCommand::UiFontDefault,
        MenuCommand::UiFont,
        MenuCommand::UiFallbackFont,
    )
}

/// 构造「终端字体」原生弹出菜单（对齐 Winc `font_menu(Setting::TerminalFont, current)`）。
#[cfg(target_os = "macos")]
pub(crate) fn term_font_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    font_menu_entries(
        current,
        COMMON_MONO_FONTS,
        true,
        MenuCommand::TermFontDefault,
        MenuCommand::TermFont,
        MenuCommand::TermFallbackFont,
    )
}

/// 构造界面或终端字体弹出菜单；`mono_first` 为真时在「其他字体」子菜单中先列其余等宽字体。
#[cfg(target_os = "macos")]
fn font_menu_entries(
    current: Option<&str>,
    common_list: &[&str],
    mono_first: bool,
    default_cmd: MenuCommand,
    font_cmd: fn(usize) -> MenuCommand,
    fallback_cmd: fn(usize) -> MenuCommand,
) -> Vec<PopupEntry> {
    let fonts = cpui_render::installed_fonts();
    let list = winc_config::font_list(current);
    let (primary, fallbacks) = list
        .split_first()
        .map_or((None, &[][..]), |(first, rest)| (Some(*first), rest));

    let (common, rest): (Vec<_>, Vec<_>) = fonts.iter().enumerate().partition(|(_, family)| {
        common_list.contains(&family.name.as_str()) || primary == Some(family.name.as_str())
    });
    let (mono, other): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|(_, family)| mono_first && family.monospaced);

    let mut menu = vec![PopupEntry::checked(
        t!("settings-font-default"),
        default_cmd,
        true,
        primary.is_none(),
    )];

    if !common.is_empty() {
        menu.push(PopupEntry::Separator);
        menu.extend(common.into_iter().map(|(i, family)| {
            PopupEntry::checked(
                family.name.clone(),
                font_cmd(i),
                true,
                primary == Some(family.name.as_str()),
            )
        }));
    }

    menu.push(PopupEntry::Separator);
    if !mono.is_empty() || !other.is_empty() {
        let mut items: Vec<PopupEntry> = mono
            .into_iter()
            .map(|(i, family)| PopupEntry::item(family.name.clone(), font_cmd(i), true))
            .collect();
        if !items.is_empty() && !other.is_empty() {
            items.push(PopupEntry::Separator);
        }
        items.extend(
            other
                .into_iter()
                .map(|(i, family)| PopupEntry::item(family.name.clone(), font_cmd(i), true)),
        );
        menu.push(PopupEntry::Submenu {
            title: Cow::Borrowed(t!("settings-font-others")),
            items,
        });
    }

    let index_of = |name: &str| fonts.iter().position(|family| family.name == name);
    let chosen: Vec<usize> = fallbacks.iter().filter_map(|&name| index_of(name)).collect();
    let primary_idx = primary.and_then(index_of);
    let mut fallback_items: Vec<PopupEntry> = chosen
        .iter()
        .map(|&i| PopupEntry::checked(fonts[i].name.clone(), fallback_cmd(i), primary.is_some(), true))
        .collect();
    if !fallback_items.is_empty() {
        fallback_items.push(PopupEntry::Separator);
    }
    fallback_items.extend(
        (0..fonts.len())
            .filter(|&i| !chosen.contains(&i) && Some(i) != primary_idx)
            .map(|i| PopupEntry::item(fonts[i].name.clone(), fallback_cmd(i), primary.is_some())),
    );
    menu.push(PopupEntry::Submenu {
        title: Cow::Borrowed(t!("settings-font-fallbacks")),
        items: fallback_items,
    });
    menu
}

/// 构造「默认 Shell」原生弹出菜单。
#[cfg(target_os = "macos")]
pub(crate) fn default_shell_menu_entries(
    shells: &[ShellChoice],
    current: Option<&str>,
) -> Vec<PopupEntry> {
    let configured = current.map(str::trim).filter(|s| !s.is_empty());
    let parsed = configured.and_then(command_words);
    let mut menu = vec![PopupEntry::checked(
        t!("settings-terminal-shell-default"),
        MenuCommand::DefaultShellSystem,
        true,
        configured.is_none(),
    )];
    if !shells.is_empty() {
        menu.push(PopupEntry::Separator);
        menu.extend(shells.iter().enumerate().map(|(i, choice)| {
            let checked = parsed
                .as_ref()
                .is_some_and(|(prog, args)| prog == &choice.program && args == &choice.args);
            PopupEntry::checked(choice.name.clone(), MenuCommand::DefaultShell(i), true, checked)
        }));
    }
    menu
}

/// 构造「启动目录」原生弹出菜单。
#[cfg(target_os = "macos")]
pub(crate) fn start_folder_menu_entries(current: Option<&str>) -> Vec<PopupEntry> {
    let custom = current.map(str::trim).filter(|s| !s.is_empty());
    vec![
        PopupEntry::checked(
            t!("settings-terminal-start-folder-default"),
            MenuCommand::StartFolderDefault,
            true,
            custom.is_none(),
        ),
        PopupEntry::Separator,
        PopupEntry::checked(
            tr("选择目录…", "Choose Folder…"),
            MenuCommand::StartFolderChoose,
            true,
            custom.is_some(),
        ),
    ]
}

/// 返回多选下拉设置项当前的选项列表 `(展示文案, 是否为当前选中)`。
fn setting_choices(key: SettingKey, config: &Config, prefs: &TincPrefs) -> Vec<(&'static str, bool)> {
    match key {
        SettingKey::Language => {
            let cur = config.language.unwrap_or_default();
            vec![
                (tr("跟随系统", "Auto"), cur == LocaleChoice::Auto),
                (Locale::ZhCn.native_name(), cur == LocaleChoice::Fixed(Locale::ZhCn)),
                (Locale::ZhHant.native_name(), cur == LocaleChoice::Fixed(Locale::ZhHant)),
                (Locale::EnUs.native_name(), cur == LocaleChoice::Fixed(Locale::EnUs)),
            ]
        }
        SettingKey::ThemeMode => {
            let cur = config.theme.unwrap_or(ThemeChoice::Auto);
            vec![
                (tr("跟随系统", "Auto"), cur == ThemeChoice::Auto),
                (tr("浅色", "Light"), cur == ThemeChoice::Light),
                (tr("深色", "Dark"), cur == ThemeChoice::Dark),
            ]
        }
        SettingKey::CursorStyle => {
            let cur = config.terminal_cursor_style.unwrap_or(CursorStyle::Block);
            vec![
                (t!("settings-cursor-style-block"), cur == CursorStyle::Block),
                (t!("settings-cursor-style-line"), cur == CursorStyle::Line),
                (t!("settings-cursor-style-underline"), cur == CursorStyle::Underline),
            ]
        }
        SettingKey::OptionAsMeta => {
            let cur = config.option_as_meta.unwrap_or(OptionAsMeta::Left);
            vec![
                (t!("settings-terminal-option-as-meta-left"), cur == OptionAsMeta::Left),
                (t!("settings-terminal-option-as-meta-right"), cur == OptionAsMeta::Right),
                (t!("settings-terminal-option-as-meta-both"), cur == OptionAsMeta::Both),
                (t!("settings-terminal-option-as-meta-none"), cur == OptionAsMeta::None),
            ]
        }
        SettingKey::QuickTerminalHotkey => {
            let cur = prefs.quick_terminal_hotkey;
            vec![
                (tr("关闭", "Off"), cur == QuickTerminalHotkey::Off),
                ("⌃`", cur == QuickTerminalHotkey::CtrlGrave),
                ("⌥Space", cur == QuickTerminalHotkey::OptionSpace),
                ("⌃Space", cur == QuickTerminalHotkey::CtrlSpace),
            ]
        }
        SettingKey::QuickTerminalPosition => {
            let cur = prefs.quick_terminal_position;
            vec![
                (QuickTerminalPosition::Top.label(), cur == QuickTerminalPosition::Top),
                (QuickTerminalPosition::Bottom.label(), cur == QuickTerminalPosition::Bottom),
                (QuickTerminalPosition::Left.label(), cur == QuickTerminalPosition::Left),
                (QuickTerminalPosition::Right.label(), cur == QuickTerminalPosition::Right),
                (QuickTerminalPosition::Center.label(), cur == QuickTerminalPosition::Center),
            ]
        }
        SettingKey::AgentNotify => {
            let cur = prefs.agent_notify;
            vec![
                (tr("不通知", "Off"), cur == AgentNotifyMode::Off),
                (tr("系统通知", "System"), cur == AgentNotifyMode::System),
                (tr("提示音", "Sound"), cur == AgentNotifyMode::Sound),
            ]
        }
        SettingKey::Osc52Write => {
            let cur = prefs.osc52_write;
            vec![
                (tr("允许", "Allow"), cur == Osc52Policy::Allow),
                (tr("每次询问", "Ask"), cur == Osc52Policy::Ask),
                (tr("禁止", "Deny"), cur == Osc52Policy::Deny),
            ]
        }
        SettingKey::BellMode => {
            let cur = prefs.bell_mode;
            vec![
                (tr("关闭", "Off"), cur == BellMode::Off),
                (tr("视觉闪烁", "Visual"), cur == BellMode::Visual),
                (tr("提示音", "Sound"), cur == BellMode::Sound),
                (tr("闪烁并响铃", "Visual & Sound"), cur == BellMode::Both),
            ]
        }
        _ => Vec::new(),
    }
}

/// 返回多选下拉设置项当前选中的展示文案。
pub(crate) fn setting_choice_label(key: SettingKey, config: &Config, prefs: &TincPrefs) -> &'static str {
    let list = setting_choices(key, config, prefs);
    list.iter()
        .find(|(_, selected)| *selected)
        .or_else(|| list.first())
        .map_or("", |(label, _)| *label)
}

/// 构造多选设置项的原生弹出菜单。
#[cfg(target_os = "macos")]
pub(crate) fn setting_menu_entries(
    key: SettingKey,
    config: &Config,
    prefs: &TincPrefs,
) -> Vec<PopupEntry> {
    setting_choices(key, config, prefs)
        .into_iter()
        .enumerate()
        .map(|(i, (label, checked))| {
            PopupEntry::checked(label, MenuCommand::SettingChoice(i), true, checked)
        })
        .collect()
}

/// 应用从多选设置下拉菜单选中的下标。
pub(crate) fn apply_setting_choice(
    key: SettingKey,
    index: usize,
    config: &mut Config,
    prefs: &mut TincPrefs,
) -> HitEffect {
    match key {
        SettingKey::Language => {
            let choice = match index {
                0 => LocaleChoice::Auto,
                1 => LocaleChoice::Fixed(Locale::ZhCn),
                2 => LocaleChoice::Fixed(Locale::ZhHant),
                3 => LocaleChoice::Fixed(Locale::EnUs),
                _ => return HitEffect::None,
            };
            config.language = (choice != LocaleChoice::Auto).then_some(choice);
            HitEffect::ConfigChanged
        }
        SettingKey::ThemeMode => {
            let choice = match index {
                0 => ThemeChoice::Auto,
                1 => ThemeChoice::Light,
                2 => ThemeChoice::Dark,
                _ => return HitEffect::None,
            };
            config.theme = Some(choice);
            HitEffect::ConfigChanged
        }
        SettingKey::CursorStyle => {
            let style = match index {
                0 => CursorStyle::Block,
                1 => CursorStyle::Line,
                2 => CursorStyle::Underline,
                _ => return HitEffect::None,
            };
            config.terminal_cursor_style = Some(style);
            HitEffect::ConfigChanged
        }
        SettingKey::OptionAsMeta => {
            let choice = match index {
                0 => OptionAsMeta::Left,
                1 => OptionAsMeta::Right,
                2 => OptionAsMeta::Both,
                3 => OptionAsMeta::None,
                _ => return HitEffect::None,
            };
            config.option_as_meta = (choice != OptionAsMeta::Left).then_some(choice);
            HitEffect::ConfigChanged
        }
        SettingKey::QuickTerminalHotkey => {
            let choice = match index {
                0 => QuickTerminalHotkey::Off,
                1 => QuickTerminalHotkey::CtrlGrave,
                2 => QuickTerminalHotkey::OptionSpace,
                3 => QuickTerminalHotkey::CtrlSpace,
                _ => return HitEffect::None,
            };
            prefs.quick_terminal_hotkey = choice;
            HitEffect::PrefsChanged
        }
        SettingKey::QuickTerminalPosition => {
            let choice = match index {
                0 => QuickTerminalPosition::Top,
                1 => QuickTerminalPosition::Bottom,
                2 => QuickTerminalPosition::Left,
                3 => QuickTerminalPosition::Right,
                4 => QuickTerminalPosition::Center,
                _ => return HitEffect::None,
            };
            prefs.quick_terminal_position = choice;
            HitEffect::PrefsChanged
        }
        SettingKey::AgentNotify => {
            let mode = match index {
                0 => AgentNotifyMode::Off,
                1 => AgentNotifyMode::System,
                2 => AgentNotifyMode::Sound,
                _ => return HitEffect::None,
            };
            prefs.agent_notify = mode;
            HitEffect::PrefsChanged
        }
        SettingKey::Osc52Write => {
            let policy = match index {
                0 => Osc52Policy::Allow,
                1 => Osc52Policy::Ask,
                2 => Osc52Policy::Deny,
                _ => return HitEffect::None,
            };
            prefs.osc52_write = policy;
            HitEffect::PrefsChanged
        }
        SettingKey::BellMode => {
            let mode = match index {
                0 => BellMode::Off,
                1 => BellMode::Visual,
                2 => BellMode::Sound,
                3 => BellMode::Both,
                _ => return HitEffect::None,
            };
            prefs.bell_mode = mode;
            HitEffect::PrefsChanged
        }
        _ => HitEffect::None,
    }
}

/// 将 [`ShellChoice`] 格式化为 `terminal.shell` 配置字符串（与 `command_words` 互逆）。
pub(crate) fn format_shell_command(choice: &ShellChoice) -> String {
    let quote = |s: &str| {
        if s.is_empty()
            || s.chars()
                .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
        {
            let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\"")
        } else {
            s.to_owned()
        }
    };
    std::iter::once(quote(&choice.program))
        .chain(choice.args.iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 选中主字体：替换列表首位，保留原有后备字体（若新主字体原本在后备中则移去）。
pub(crate) fn choose_primary_font(current: Option<&str>, name: &str) -> String {
    let list = winc_config::font_list(current);
    let rest = list.into_iter().skip(1).filter(|&n| n != name);
    let combined: Vec<&str> = std::iter::once(name).chain(rest).collect();
    combined.join(", ")
}

/// 切换后备字体：不在列表中时追加到末尾，已在其中时移去；未设置主字体或点中主字体时返回 `None`。
pub(crate) fn toggle_fallback_font(current: Option<&str>, name: &str) -> Option<String> {
    let mut list = winc_config::font_list(current);
    if list.first().is_none_or(|&first| first == name) {
        return None;
    }
    match list.iter().position(|&n| n == name) {
        Some(at) => {
            list.remove(at);
        }
        None => list.push(name),
    }
    Some(list.join(", "))
}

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
        for is_macos in [true, false] {
            let pages = Page::all_for_platform(is_macos);
            assert_eq!(pages.len(), if is_macos { 7 } else { 6 });

            let mut seen = Vec::new();
            for &page in pages {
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

            // 除自定义 Agent 集成区块内的 `AgentNotify` 外，其余平台可用设置项都必须恰好出现一次。
            let expected: Vec<SettingKey> = ALL_SETTINGS
                .into_iter()
                .filter(|&k| k != SettingKey::AgentNotify && k.is_available_on(is_macos))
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
            assert_eq!(SettingKey::AgentNotify.spec().page, Page::Integration);
        }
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

        let parsed = TincPrefs::from_json_str(&json);
        assert_eq!(parsed, prefs);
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
}
