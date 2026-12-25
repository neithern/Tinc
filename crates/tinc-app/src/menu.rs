//! 菜单命令定义（跨平台，供顶部菜单栏与右键菜单共用）。

/// Tinc 菜单栏与右键菜单可触发的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuCommand {
    /// 打开设置浮层（`⌘,`）。
    Settings,
    /// 打开设置的「快捷键」页。
    Shortcuts,
    /// 打开设置的「关于」页。
    About,
    /// 查看当前版本或新版本的更新日志。
    ReleaseNotes,
    /// 在默认浏览器中打开项目主页。
    OpenGitHub,
    /// 检查是否有新版本。
    CheckForUpdates,
    /// 新建终端标签（`⌘T`）。
    NewTab,
    /// 恢复最近关闭的终端标签（`⇧⌘T`）。
    ReopenClosedTab,
    /// 新建独立终端窗口（`⌘N`）。
    NewWindow,
    /// 向右拆分当前终端（`⌘D`）。
    SplitRight,
    /// 向下拆分当前终端（`⇧⌘D`）。
    SplitDown,
    /// 临时放大或还原当前分屏窗格（`⇧⌘↩`）。
    ToggleZoomPane,
    /// 均分当前标签的所有分屏比例（`⌥⌘=`）。
    EqualizeSplits,
    /// 交换当前窗格与下一个窗格的位置（`⌥⌘O`）。
    SwapPaneNext,
    /// 将当前分屏窗格拆出为独立标签页（`⌃⇧⌘D`）。
    DetachPane,
    /// 开关当前标签的广播输入（`⌥⌘I`）。
    ToggleBroadcastInput,
    /// 显示或隐藏全局下拉终端。
    ToggleQuickTerminal,
    /// 打开或关闭 Agent 状态总览与快速回复面板（`⇧⌘A`）。
    ToggleAgentPanel,
    /// 切换当前窗格的外部写入锁定保护（`⇧⌘L`）。
    ToggleLockPane,
    /// 将当前选区或最近失败命令发送给 Agent 窗格（`⇧⌘E`）。
    SendToAgent,
    /// 关闭当前窗格或标签（`⌘W`）。
    ClosePane,
    /// 关闭当前窗口（`⇧⌘W`）。
    CloseWindow,
    /// 复制（`⌘C`）。
    Copy,
    /// 剪切（`⌘X`，仅单行输入框生效）。
    Cut,
    /// 粘贴（`⌘V`）。
    Paste,
    /// 全选（`⌘A`）。
    SelectAll,
    /// 打开查找条（`⌘F`）。
    Find,
    /// 打开跨标签/跨窗格全局查找浮层（`⇧⌘F`）。
    GlobalFind,
    /// 打开命令面板（「显示命令面板」，macOS `⇧⌘P` / Linux `Ctrl+Shift+P`）。
    ShowCommands,
    /// 打开快速切换目录面板（无前缀目录导航，macOS `⌘P` / Linux `Ctrl+Alt+P`）。
    QuickOpenDir,
    /// 清屏与回滚（`⌘K`）。
    Clear,
    /// 放大窗口缩放（`⌘+`）。
    ZoomIn,
    /// 缩小窗口缩放（`⌘-`）。
    ZoomOut,
    /// 恢复窗口实际大小（`⌘0`）。
    ZoomReset,
    /// 切换到上一个标签（`⇧⌘[`）。
    PrevTab,
    /// 切换到下一个标签（`⇧⌘]`）。
    NextTab,
    /// 切换到上一个拆分窗格（`⌘[`）。
    PrevPane,
    /// 切换到下一个拆分窗格（`⌘]`）。
    NextPane,
    /// 切换到左侧拆分窗格（`⌥⌘←`）。
    FocusPaneLeft,
    /// 切换到右侧拆分窗格（`⌥⌘→`）。
    FocusPaneRight,
    /// 切换到上方拆分窗格（`⌥⌘↑`）。
    FocusPaneUp,
    /// 切换到下方拆分窗格（`⌥⌘↓`）。
    FocusPaneDown,
    /// 跳转到上一个命令块（`⌘↑`）。
    PrevBlock,
    /// 跳转到下一个命令块（`⌘↓`）。
    NextBlock,
    /// 折叠当前或最近命令块的输出（`⌥⌘[`）。
    FoldOutput,
    /// 展开当前或最近命令块的输出（`⌥⌘]`）。
    UnfoldOutput,
    /// 跳转到下一个需要关注的终端窗格（`⇧⌘.`）。
    NextAttention,
    /// 重命名指定下标的标签。
    RenameTab(usize),
    /// 复制指定下标的标签（沿用工作目录在右侧新建）。
    DuplicateTab(usize),
    /// 固定或取消固定指定下标的标签。
    TogglePinTab(usize),
    /// 关闭指定下标的标签。
    CloseTab(usize),
    /// 关闭除指定下标及已固定标签外的所有其他标签。
    CloseOtherTabs(usize),
    /// 使用指定下标的本地 Shell 新建标签。
    NewTabWithShell(usize),
    /// 复制指定命令块 ID 的命令文本。
    CopyCommand(u32),
    /// 复制指定命令块 ID 的输出文本。
    CopyOutput(u32),
    /// 重新运行指定命令块 ID 的命令。
    RerunCommand(u32),
    /// 将指定命令块 ID 的命令与输出发给 Agent 窗格。
    SendBlockToAgent(u32),
    /// 将界面字体恢复为系统默认。
    UiFontDefault,
    /// 将界面主字体设为 [`cpui_render::installed_fonts`] 中的指定下标。
    UiFont(usize),
    /// 切换界面后备字体（[`cpui_render::installed_fonts`] 中的指定下标）。
    UiFallbackFont(usize),
    /// 将终端字体恢复为系统默认。
    TermFontDefault,
    /// 将终端主字体设为 [`cpui_render::installed_fonts`] 中的指定下标。
    TermFont(usize),
    /// 切换终端后备字体（[`cpui_render::installed_fonts`] 中的指定下标）。
    TermFallbackFont(usize),
    /// 将默认 Shell 恢复为系统默认。
    DefaultShellSystem,
    /// 将默认 Shell 设为已检测列表中的指定下标。
    DefaultShell(usize),
    /// 将终端启动目录恢复为主目录。
    StartFolderDefault,
    /// 弹出系统目录选择器以设置终端启动目录。
    StartFolderChoose,
    /// 临时新建一个本地 `herdr-core` 托管终端标签（不改变默认终端后端）。
    NewHcTab,
    /// 弹出可附加的运行中 `herdr-core` 终端列表菜单。
    AttachHcMenu,
    /// 附加到最近一次列表缓存中指定下标的 `herdr-core` 终端。
    AttachHcTerminal(usize),
    /// 复制指定下标标签当前窗格的 `herdr-core` 终端地址。
    CopyHcAddress(usize),
    /// 弹出已配置的远程 `herdr-core` 机器列表菜单。
    RemoteHcMachinesMenu,
    /// 在最近一次远程机器列表缓存中指定下标的机器上新建终端。
    NewHcTabOnMachine(usize),
    /// 连接到本机 SSH 配置缓存中指定下标的主机。
    ConnectSshHost(usize),
    /// 从查找条搜索历史下拉菜单选择指定下标的历史词。
    PickSearchHistory(usize),
    /// 清空全部终端搜索历史。
    ClearSearchHistory,
    /// 从设置项多选下拉菜单选择指定下标的选项。
    SettingChoice(usize),
    /// 将默认 Agent 设为「自动选择（首个已安装）」。
    DefaultAgentAuto,
    /// 将默认 Agent 设为 [`crate::agent::AgentKind::ALL`] 中指定下标的 Agent。
    DefaultAgent(usize),
    /// 切换行内快捷指令的目标 Agent 为 [`crate::agent::AgentKind::ALL`] 中指定下标的 Agent。
    InlineAgentTarget(usize),
    /// 切换行内快捷指令的目标 Agent 为 `custom_agents` 中指定下标的自定义 Agent。
    InlineCustomAgentTarget(usize),
    /// 新建一个直接运行指定 Agent 交互式 TUI 的终端标签。
    NewAgentTab(usize),
    /// 新建一个直接运行指定自定义 Agent 的终端标签。
    NewCustomAgentTab(usize),
    /// 跳转到设置页「Agent」分类并展开添加自定义 Agent 表单。
    AddCustomAgent,
    /// 将指定下标的标签页移动到新建的独立终端窗口。
    MoveTabToNewWindow(usize),
    /// 将当前窗口的活动标签页移动到指定窗口键对应的已打开窗口。
    MoveTabToWindow(u32),
    /// 切换当前窗口全屏状态（非 macOS 应用菜单使用）。
    ToggleFullScreen,
    /// 最小化当前窗口（非 macOS 应用菜单使用）。
    MinimizeWindow,
    /// 最大化或还原当前窗口（非 macOS 应用菜单使用）。
    ToggleMaximizeWindow,
    /// 退出 Tinc 应用（非 macOS 应用菜单使用）。
    Quit,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod nsmenu_tags {
    pub(super) const RENAME_BASE: isize = 10_000;
    pub(super) const CLOSE_BASE: isize = 20_000;
    pub(super) const SHELL_BASE: isize = 30_000;
    pub(super) const DEFAULT_SHELL_BASE: isize = 40_000;
    pub(super) const COPY_CMD_BASE: isize = 100_000;
    pub(super) const COPY_OUT_BASE: isize = 200_000;
    pub(super) const RERUN_CMD_BASE: isize = 300_000;
    pub(super) const UI_FONT_BASE: isize = 400_000;
    pub(super) const UI_FALLBACK_FONT_BASE: isize = 500_000;
    pub(super) const TERM_FONT_BASE: isize = 600_000;
    pub(super) const TERM_FALLBACK_FONT_BASE: isize = 700_000;
    pub(super) const ATTACH_HC_BASE: isize = 800_000;
    pub(super) const COPY_HC_ADDR_BASE: isize = 900_000;
    pub(super) const REMOTE_HC_MACHINE_BASE: isize = 1_000_000;
    pub(super) const CONNECT_SSH_BASE: isize = 1_100_000;
    pub(super) const SEND_BLOCK_AGENT_BASE: isize = 1_200_000;
    pub(super) const PIN_TAB_BASE: isize = 1_300_000;
    pub(super) const CLOSE_OTHER_TABS_BASE: isize = 1_400_000;
    pub(super) const SEARCH_HISTORY_BASE: isize = 1_500_000;
    pub(super) const SETTING_CHOICE_BASE: isize = 1_600_000;
    pub(super) const DUPLICATE_TAB_BASE: isize = 1_700_000;
    pub(super) const DEFAULT_AGENT_BASE: isize = 1_800_000;
    pub(super) const INLINE_AGENT_BASE: isize = 1_900_000;
    pub(super) const INLINE_CUSTOM_AGENT_BASE: isize = 1_950_000;
    pub(super) const NEW_AGENT_TAB_BASE: isize = 2_000_000;
    pub(super) const NEW_CUSTOM_AGENT_TAB_BASE: isize = 2_050_000;
    pub(super) const MOVE_TAB_NEW_WIN_BASE: isize = 2_100_000;
    pub(super) const MOVE_TAB_WIN_BASE: isize = 2_200_000;
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]
use nsmenu_tags::*;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl MenuCommand {
    /// 编码为 `NSMenuItem.tag` 使用的整数编号。
    pub fn to_tag(self) -> isize {
        match self {
            Self::Settings => 1,
            Self::Shortcuts => 2,
            Self::About => 3,
            Self::NewTab => 4,
            Self::NewWindow => 5,
            Self::SplitRight => 6,
            Self::SplitDown => 33,
            Self::ToggleZoomPane => 34,
            Self::EqualizeSplits => 48,
            Self::SwapPaneNext => 49,
            Self::ReopenClosedTab => 50,
            Self::DetachPane => 51,
            Self::ToggleBroadcastInput => 39,
            Self::ToggleQuickTerminal => 40,
            Self::ToggleAgentPanel => 41,
            Self::ToggleLockPane => 42,
            Self::SendToAgent => 43,
            Self::ClearSearchHistory => 44,
            Self::CheckForUpdates => 45,
            Self::OpenGitHub => 46,
            Self::ReleaseNotes => 55,
            Self::ClosePane => 7,
            Self::CloseWindow => 8,
            Self::Copy => 9,
            Self::Cut => 47,
            Self::Paste => 10,
            Self::SelectAll => 11,
            Self::Find => 12,
            Self::GlobalFind => 52,
            Self::ShowCommands => 60,
            Self::QuickOpenDir => 61,
            Self::Clear => 13,
            Self::ZoomIn => 14,
            Self::ZoomOut => 15,
            Self::ZoomReset => 16,
            Self::PrevTab => 17,
            Self::NextTab => 18,
            Self::PrevPane => 19,
            Self::NextPane => 20,
            Self::FocusPaneLeft => 35,
            Self::FocusPaneRight => 36,
            Self::FocusPaneUp => 37,
            Self::FocusPaneDown => 38,
            Self::PrevBlock => 21,
            Self::NextBlock => 22,
            Self::FoldOutput => 23,
            Self::UnfoldOutput => 24,
            Self::NextAttention => 25,
            Self::UiFontDefault => 26,
            Self::TermFontDefault => 27,
            Self::DefaultShellSystem => 28,
            Self::StartFolderDefault => 29,
            Self::StartFolderChoose => 30,
            Self::AttachHcMenu => 31,
            Self::RemoteHcMachinesMenu => 32,
            Self::DefaultAgentAuto => 53,
            Self::NewHcTab => 54,
            Self::RenameTab(i) => RENAME_BASE + i as isize,
            Self::CloseTab(i) => CLOSE_BASE + i as isize,
            Self::NewTabWithShell(i) => SHELL_BASE + i as isize,
            Self::DefaultShell(i) => DEFAULT_SHELL_BASE + i as isize,
            Self::CopyCommand(id) => COPY_CMD_BASE + id as isize,
            Self::CopyOutput(id) => COPY_OUT_BASE + id as isize,
            Self::RerunCommand(id) => RERUN_CMD_BASE + id as isize,
            Self::UiFont(i) => UI_FONT_BASE + i as isize,
            Self::UiFallbackFont(i) => UI_FALLBACK_FONT_BASE + i as isize,
            Self::TermFont(i) => TERM_FONT_BASE + i as isize,
            Self::TermFallbackFont(i) => TERM_FALLBACK_FONT_BASE + i as isize,
            Self::AttachHcTerminal(i) => ATTACH_HC_BASE + i as isize,
            Self::CopyHcAddress(i) => COPY_HC_ADDR_BASE + i as isize,
            Self::NewHcTabOnMachine(i) => REMOTE_HC_MACHINE_BASE + i as isize,
            Self::ConnectSshHost(i) => CONNECT_SSH_BASE + i as isize,
            Self::SendBlockToAgent(id) => SEND_BLOCK_AGENT_BASE + id as isize,
            Self::TogglePinTab(i) => PIN_TAB_BASE + i as isize,
            Self::CloseOtherTabs(i) => CLOSE_OTHER_TABS_BASE + i as isize,
            Self::PickSearchHistory(i) => SEARCH_HISTORY_BASE + i as isize,
            Self::SettingChoice(i) => SETTING_CHOICE_BASE + i as isize,
            Self::DuplicateTab(i) => DUPLICATE_TAB_BASE + i as isize,
            Self::DefaultAgent(i) => DEFAULT_AGENT_BASE + i as isize,
            Self::InlineAgentTarget(i) => INLINE_AGENT_BASE + i as isize,
            Self::InlineCustomAgentTarget(i) => INLINE_CUSTOM_AGENT_BASE + i as isize,
            Self::NewAgentTab(i) => NEW_AGENT_TAB_BASE + i as isize,
            Self::NewCustomAgentTab(i) => NEW_CUSTOM_AGENT_TAB_BASE + i as isize,
            Self::AddCustomAgent => 62,
            Self::MoveTabToNewWindow(i) => MOVE_TAB_NEW_WIN_BASE + i as isize,
            Self::MoveTabToWindow(key) => MOVE_TAB_WIN_BASE + key as isize,
            Self::ToggleFullScreen => 56,
            Self::MinimizeWindow => 57,
            Self::ToggleMaximizeWindow => 58,
            Self::Quit => 59,
        }
    }

    /// 是否属于设置窗口允许响应且仅作用于当前焦点窗口的本地菜单命令。
    pub fn is_settings_window_command(self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::Paste
                | Self::Cut
                | Self::SelectAll
                | Self::ClosePane
                | Self::CloseWindow
                | Self::ToggleFullScreen
                | Self::MinimizeWindow
                | Self::ToggleMaximizeWindow
                | Self::Quit
                | Self::ZoomIn
                | Self::ZoomOut
                | Self::ZoomReset
                | Self::UiFontDefault
                | Self::UiFont(_)
                | Self::UiFallbackFont(_)
                | Self::TermFontDefault
                | Self::TermFont(_)
                | Self::TermFallbackFont(_)
                | Self::DefaultShellSystem
                | Self::DefaultShell(_)
                | Self::StartFolderDefault
                | Self::StartFolderChoose
                | Self::DefaultAgentAuto
                | Self::DefaultAgent(_)
                | Self::SettingChoice(_)
        )
    }

    /// 从 `NSMenuItem.tag` 解码命令。
    pub fn from_tag(tag: isize) -> Option<Self> {
        if tag >= MOVE_TAB_WIN_BASE {
            return Some(Self::MoveTabToWindow((tag - MOVE_TAB_WIN_BASE) as u32));
        }
        if tag >= MOVE_TAB_NEW_WIN_BASE {
            return Some(Self::MoveTabToNewWindow(
                (tag - MOVE_TAB_NEW_WIN_BASE) as usize,
            ));
        }
        if tag >= NEW_CUSTOM_AGENT_TAB_BASE {
            return Some(Self::NewCustomAgentTab(
                (tag - NEW_CUSTOM_AGENT_TAB_BASE) as usize,
            ));
        }
        if tag >= NEW_AGENT_TAB_BASE {
            return Some(Self::NewAgentTab((tag - NEW_AGENT_TAB_BASE) as usize));
        }
        if tag >= INLINE_CUSTOM_AGENT_BASE {
            return Some(Self::InlineCustomAgentTarget(
                (tag - INLINE_CUSTOM_AGENT_BASE) as usize,
            ));
        }
        if tag >= INLINE_AGENT_BASE {
            return Some(Self::InlineAgentTarget((tag - INLINE_AGENT_BASE) as usize));
        }
        if tag >= DEFAULT_AGENT_BASE {
            return Some(Self::DefaultAgent((tag - DEFAULT_AGENT_BASE) as usize));
        }
        if tag >= DUPLICATE_TAB_BASE {
            return Some(Self::DuplicateTab((tag - DUPLICATE_TAB_BASE) as usize));
        }
        if tag >= SETTING_CHOICE_BASE {
            return Some(Self::SettingChoice((tag - SETTING_CHOICE_BASE) as usize));
        }
        if tag >= SEARCH_HISTORY_BASE {
            return Some(Self::PickSearchHistory((tag - SEARCH_HISTORY_BASE) as usize));
        }
        if tag >= CLOSE_OTHER_TABS_BASE {
            return Some(Self::CloseOtherTabs((tag - CLOSE_OTHER_TABS_BASE) as usize));
        }
        if tag >= PIN_TAB_BASE {
            return Some(Self::TogglePinTab((tag - PIN_TAB_BASE) as usize));
        }
        if tag >= SEND_BLOCK_AGENT_BASE {
            return Some(Self::SendBlockToAgent((tag - SEND_BLOCK_AGENT_BASE) as u32));
        }
        if tag >= CONNECT_SSH_BASE {
            return Some(Self::ConnectSshHost((tag - CONNECT_SSH_BASE) as usize));
        }
        if tag >= REMOTE_HC_MACHINE_BASE {
            return Some(Self::NewHcTabOnMachine(
                (tag - REMOTE_HC_MACHINE_BASE) as usize,
            ));
        }
        if tag >= COPY_HC_ADDR_BASE {
            return Some(Self::CopyHcAddress((tag - COPY_HC_ADDR_BASE) as usize));
        }
        if tag >= ATTACH_HC_BASE {
            return Some(Self::AttachHcTerminal((tag - ATTACH_HC_BASE) as usize));
        }
        if tag >= TERM_FALLBACK_FONT_BASE {
            return Some(Self::TermFallbackFont(
                (tag - TERM_FALLBACK_FONT_BASE) as usize,
            ));
        }
        if tag >= TERM_FONT_BASE {
            return Some(Self::TermFont((tag - TERM_FONT_BASE) as usize));
        }
        if tag >= UI_FALLBACK_FONT_BASE {
            return Some(Self::UiFallbackFont((tag - UI_FALLBACK_FONT_BASE) as usize));
        }
        if tag >= UI_FONT_BASE {
            return Some(Self::UiFont((tag - UI_FONT_BASE) as usize));
        }
        if tag >= RERUN_CMD_BASE {
            return Some(Self::RerunCommand((tag - RERUN_CMD_BASE) as u32));
        }
        if tag >= COPY_OUT_BASE {
            return Some(Self::CopyOutput((tag - COPY_OUT_BASE) as u32));
        }
        if tag >= COPY_CMD_BASE {
            return Some(Self::CopyCommand((tag - COPY_CMD_BASE) as u32));
        }
        if tag >= DEFAULT_SHELL_BASE {
            return Some(Self::DefaultShell((tag - DEFAULT_SHELL_BASE) as usize));
        }
        if tag >= SHELL_BASE {
            return Some(Self::NewTabWithShell((tag - SHELL_BASE) as usize));
        }
        if tag >= CLOSE_BASE {
            return Some(Self::CloseTab((tag - CLOSE_BASE) as usize));
        }
        if tag >= RENAME_BASE {
            return Some(Self::RenameTab((tag - RENAME_BASE) as usize));
        }
        Some(match tag {
            1 => Self::Settings,
            2 => Self::Shortcuts,
            3 => Self::About,
            4 => Self::NewTab,
            5 => Self::NewWindow,
            6 => Self::SplitRight,
            7 => Self::ClosePane,
            8 => Self::CloseWindow,
            9 => Self::Copy,
            10 => Self::Paste,
            11 => Self::SelectAll,
            12 => Self::Find,
            13 => Self::Clear,
            14 => Self::ZoomIn,
            15 => Self::ZoomOut,
            16 => Self::ZoomReset,
            17 => Self::PrevTab,
            18 => Self::NextTab,
            19 => Self::PrevPane,
            20 => Self::NextPane,
            21 => Self::PrevBlock,
            22 => Self::NextBlock,
            23 => Self::FoldOutput,
            24 => Self::UnfoldOutput,
            25 => Self::NextAttention,
            26 => Self::UiFontDefault,
            27 => Self::TermFontDefault,
            28 => Self::DefaultShellSystem,
            29 => Self::StartFolderDefault,
            30 => Self::StartFolderChoose,
            31 => Self::AttachHcMenu,
            32 => Self::RemoteHcMachinesMenu,
            33 => Self::SplitDown,
            34 => Self::ToggleZoomPane,
            35 => Self::FocusPaneLeft,
            36 => Self::FocusPaneRight,
            37 => Self::FocusPaneUp,
            38 => Self::FocusPaneDown,
            39 => Self::ToggleBroadcastInput,
            40 => Self::ToggleQuickTerminal,
            41 => Self::ToggleAgentPanel,
            42 => Self::ToggleLockPane,
            43 => Self::SendToAgent,
            44 => Self::ClearSearchHistory,
            45 => Self::CheckForUpdates,
            46 => Self::OpenGitHub,
            47 => Self::Cut,
            48 => Self::EqualizeSplits,
            49 => Self::SwapPaneNext,
            50 => Self::ReopenClosedTab,
            51 => Self::DetachPane,
            52 => Self::GlobalFind,
            53 => Self::DefaultAgentAuto,
            54 => Self::NewHcTab,
            55 => Self::ReleaseNotes,
            56 => Self::ToggleFullScreen,
            57 => Self::MinimizeWindow,
            58 => Self::ToggleMaximizeWindow,
            59 => Self::Quit,
            60 => Self::ShowCommands,
            61 => Self::QuickOpenDir,
            62 => Self::AddCustomAgent,
            _ => return None,
        })
    }
}

/// 弹出菜单项左侧图标：内置 Agent 官方图标或自定义 Agent 双字母徽标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuIcon {
    /// 内置 AI Agent 官方图标。
    Agent(crate::agent::AgentKind),
    /// 用户自定义 Agent 展示名（用于渲染双字母/中文单字圆角徽标）。
    CustomAgent(String),
}

/// 原生弹出菜单条目（统一支持右键菜单、副标题、勾选状态与子菜单）。
#[derive(Debug, Clone)]
pub enum PopupEntry {
    /// 可点击菜单项。
    Item {
        /// 菜单标题。
        title: std::borrow::Cow<'static, str>,
        /// 可选的第二行小字说明（macOS 14.4+ 原生 `NSMenuItem.subtitle`，旧系统回退为 `title — subtitle`）。
        subtitle: Option<std::borrow::Cow<'static, str>>,
        /// 点击后触发的命令。
        command: MenuCommand,
        /// 是否可点击。
        enabled: bool,
        /// 是否显示勾选标记。
        checked: bool,
        /// 可选的左侧 AI Agent 徽标图标。
        icon: Option<MenuIcon>,
    },
    /// 分隔线。
    Separator,
    /// 子菜单。
    Submenu {
        /// 子菜单标题。
        title: std::borrow::Cow<'static, str>,
        /// 子菜单条目。
        items: Vec<PopupEntry>,
    },
}

impl PopupEntry {
    /// 创建一个普通菜单项（无副标题、未勾选）。
    pub fn item(
        title: impl Into<std::borrow::Cow<'static, str>>,
        command: MenuCommand,
        enabled: bool,
    ) -> Self {
        Self::Item {
            title: title.into(),
            subtitle: None,
            command,
            enabled,
            checked: false,
            icon: None,
        }
    }

    /// 创建一个带勾选状态的菜单项。
    pub fn checked(
        title: impl Into<std::borrow::Cow<'static, str>>,
        command: MenuCommand,
        enabled: bool,
        checked: bool,
    ) -> Self {
        Self::Item {
            title: title.into(),
            subtitle: None,
            command,
            enabled,
            checked,
            icon: None,
        }
    }

    /// 为菜单项附加第二行小字说明。
    pub fn with_subtitle(mut self, text: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        if let Self::Item { subtitle, .. } = &mut self {
            *subtitle = Some(text.into());
        }
        self
    }

    /// 为菜单项附加左侧内置 AI Agent 官方图标。
    pub fn with_agent_icon(mut self, kind: crate::agent::AgentKind) -> Self {
        if let Self::Item { icon, .. } = &mut self {
            *icon = Some(MenuIcon::Agent(kind));
        }
        self
    }

    /// 为菜单项附加左侧自定义 Agent 双字母徽标图标。
    pub fn with_custom_agent_icon(mut self, name: impl Into<String>) -> Self {
        if let Self::Item { icon, .. } = &mut self {
            *icon = Some(MenuIcon::CustomAgent(name.into()));
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::MenuCommand;

    #[test]
    fn move_tab_menu_commands_roundtrip_tags() {
        for cmd in [
            MenuCommand::MoveTabToNewWindow(0),
            MenuCommand::MoveTabToNewWindow(7),
            MenuCommand::MoveTabToWindow(1),
            MenuCommand::MoveTabToWindow(42),
        ] {
            assert_eq!(MenuCommand::from_tag(cmd.to_tag()), Some(cmd));
        }
    }
}
