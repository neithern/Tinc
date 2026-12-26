//! settings.rs 内联实现块，按模块治理要求拆分到独立子模块。

use super::*;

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
                Self::OptionAsMeta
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
                Some(if cfg!(target_os = "macos") {
                    tr("命令行内单击移光标（关闭后可用 ⌥+单击）", "Click prompt to move cursor (⌥+Click when off)")
                } else {
                    tr("命令行内单击移光标（关闭后可用 Alt+单击）", "Click prompt to move cursor (Alt+Click when off)")
                }),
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
                if cfg!(target_os = "macos") {
                    tr("毛玻璃背景", "Background Vibrancy")
                } else {
                    tr("背景透明", "Background Transparency")
                },
                None,
                "vibrancy blur glass frosted scope chrome whole frame pane tab 毛玻璃 模糊 透明 背景 范围 关闭 外框 整窗 窗格 标签",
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
            SettingKey::RemoteIpcPolicy => (
                Page::Integration,
                tr("远端协作权限", "Remote Collaboration"),
                Some(tr(
                    "仅允许远端只读查询与桌面通知，拦截本地写入与分屏操作",
                    "Allow remote read-only queries & notifications; block local writes",
                )),
                "remote ssh ipc socket proxy trust permission policy 远端 远程 协作 权限 反向 转发 信任 安全",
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
            SettingKey::SessionHistory => (
                Page::Agent,
                tr("会话历史跳转条", "Session History Rail"),
                None,
                "agent session history rail jump outline minimap 会话 历史 跳转 竖条 大纲 目录",
            ),
            SettingKey::AgentNotify => (
                Page::Agent,
                tr("Agent 状态提醒", "Agent Alerts"),
                None,
                "agent notify notification sound alert mcp hooks skill 通知 提醒 状态 提示音 系统通知 不通知 集成",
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
