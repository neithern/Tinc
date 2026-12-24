//! Tinc 单窗口应用状态与完整终端交互逻辑（渲染已拆分至 `crate::view`）。

pub(crate) mod appearance;
pub use appearance::build_font_set;
pub(crate) use appearance::terminal_palette_for;
use appearance::{configured_fonts, palette_for};

/// 返回当前平台的系统内置提示音名称列表（跨平台统一入口）。
pub(crate) fn system_sound_names() -> &'static [String] {
    #[cfg(target_os = "macos")]
    {
        crate::macos::system_sound_names()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        crate::linux_chrome::system_sound_names()
    }
    #[cfg(not(unix))]
    {
        &[]
    }
}

/// 异步播放一条系统提示音（跨平台统一入口，替代各处重复的 `#[cfg]` 平台分发）。
pub(crate) fn play_notification_sound(sound_name: &str) {
    #[cfg(target_os = "macos")]
    crate::macos::play_notification_sound(sound_name);
    #[cfg(all(unix, not(target_os = "macos")))]
    crate::linux_chrome::play_notification_sound(sound_name);
    #[cfg(not(unix))]
    let _ = sound_name;
}

/// 发送一条桌面系统通知（跨平台统一入口，替代各处重复的 `#[cfg]` 平台分发）。
pub(crate) fn post_system_notification(title: &str, subtitle: &str, body: &str) {
    #[cfg(target_os = "macos")]
    crate::macos::post_notification(title, subtitle, body);
    #[cfg(all(unix, not(target_os = "macos")))]
    crate::linux_chrome::post_notification(title, subtitle, body);
    #[cfg(not(unix))]
    let _ = (title, subtitle, body);
}
/// `herdr-core`（`hc`）终端后端集成。
pub mod hc;
/// 轻量级渲染性能采样（由 `TINC_PERF` 环境变量启用）。
mod perf;
mod confirm;
mod clipboard;
pub(crate) use clipboard::Clipboard;
pub(crate) use confirm::{ConfirmAction, ConfirmDialog, ConfirmHit};
pub(crate) mod find;
pub(crate) mod geometry;
mod render_loop;
mod init;
pub(crate) mod ui_state;
pub(crate) mod tabs;
#[path = "app/hc/ops.rs"]
mod hc_ops;
pub(crate) mod helper;
use helper::{integration_dir, local_env, os_bytes};
mod keyboard;
pub(crate) mod links;
pub(crate) use links::{open_paths_with_system, open_url};
pub(crate) mod ssh_config;
use ssh_config::local_ssh_hosts_cached;
use ssh_config::{SshUrlSpec, parse_ssh_url_spec};
pub(crate) mod agent_panel;
pub(crate) mod inline_agent;
pub(crate) mod ipc_ops;
use ipc_ops::effective_status;
/// 嵌套二叉分屏布局树与单窗格最大化。
pub(crate) mod layout;
use layout::{PaneDir, SplitAxis, SplitDivider, TabLayout};
mod menu_ops;
mod mouse;
pub(crate) mod output;
pub(crate) mod palette;
pub(crate) mod paste;
pub(crate) mod popup_menu;
/// 远端 Tinc 协作（静默能力探测、远端 Agent 联动与远端文件本地预览）。
pub(crate) mod remote_collab;
/// 设置浮层状态与动作（外观、终端、快捷键、关于）。
pub mod settings;
/// 自定义快捷键核心模型、零分配查表与冲突校验。
pub(crate) mod shortcuts;
/// 独立会话状态持久化（`state.json`）。
pub mod state;
/// 终端会话、光标规则与拆分管理。
pub mod terminal;
/// 检查更新（对比 GitHub `VERSION` 并通过主窗口 Toast 通知）。
pub(crate) mod update;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// 单个终端标签内允许拆分的最大窗格总数（配合窗口尺寸自适应最小宽高，不再写死固定行列数）。
pub(crate) const MAX_PANES_PER_TAB: usize = 25;

/// 触发窗格拆分上限的具体原因（用于区分总数上限与窄/矮窗口尺寸不足提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SplitLimit {
    /// 已达单标签最大窗格总数（25 个）。
    Panes,
    /// 当前所在行/窗格宽度不足，拆后将低于最小可用宽度。
    TooNarrow,
    /// 当前所在列/窗格高度不足，拆后将低于最小可用高度。
    TooShort,
}

impl SplitLimit {
    /// 返回达到拆分上限时的统一提示文案（快捷键/工具栏 Toast 与 IPC/MCP 错误共用）。
    pub(crate) fn notice(self) -> &'static str {
        match self {
            Self::Panes => crate::i18n::tr(
                "单个终端最多支持 25 个窗格",
                "A terminal tab can have at most 25 panes",
            ),
            Self::TooNarrow => crate::i18n::tr(
                "当前窗格宽度不足，无法继续向右拆分",
                "Pane is too narrow to split horizontally",
            ),
            Self::TooShort => crate::i18n::tr(
                "当前窗格高度不足，无法继续向下拆分",
                "Pane is too short to split vertically",
            ),
        }
    }
}

use cpui_render::{Color, Font, FontSystem, Metrics, Rect, Renderer};
use winc_config::{Config, OptionAsMeta, TerminalRightClick, ThemeChoice, WindowFrame};
use winc_editor::TextSearch;
use winc_i18n::t;

use winc_pty::client::{Client, Poll};
use winc_pty::input::{self, Button as TermButton, Key as TermKey, Mods, MouseAction};
use winc_pty::protocol::{
    Event, FromHelper, MAGIC, Modes, ProgramStatus, Size, StatusKind, StatusState,
    Theme as PtyTheme, ToHelper, VERSION,
};
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, TouchPhase};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, UserAttentionType, Window};

use crate::field::{TextField, Unit as FieldUnit};
use crate::menu::MenuCommand;
use crate::theme::{
    ISLAND_MARGIN, Palette, TAB_HEIGHT, TERMINAL_FONT, TOOLTIP_DELAY, TOP_BAR, Themes,
    ViewFonts,
};

/// 主窗口顶栏总高度（52pt，对齐 macOS 访达统一工具栏与系统红绿灯中心）。
pub(crate) const HEADER_HEIGHT: f32 = 2.0 * ISLAND_MARGIN + TOP_BAR;
/// 顶栏标签项高度（32pt；加上下各 2pt 轨道内边距后外层轨道为 36pt，对齐 macOS 访达工具栏控件高度）。
pub(crate) const TAB_PILL_HEIGHT: f32 = 32.0;
use terminal::{
    Point, SETTLE, Selection, ShellChoice, TabEnd, TermTab, Unit, ViewRow, col_at, insert_pane,
    logical_text, put_group, take_group,
};

pub(crate) use ui_state::*;
pub use ui_state::ThemeState;

/// 供零拷贝挂载的 `winc-app` 子模块（如 `app/terminal/cursor.rs`）和 `crate::view` 统一引用的别名。
pub(crate) type App = TincApp;

/// 供零拷贝挂载的 `winc-app/src/macos/text_input.rs` 派发原生文字事件的最小事件类型。
#[cfg(target_os = "macos")]
pub(crate) enum UserEvent {
    /// 字符面板或输入法在按键外直接插入的文字。
    NativeText(String),
}

/// 系统交由 Tinc 打开的外部目标（本地文件/目录或 `ssh://` 链接）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum OpenTarget {
    /// 本地目录、脚本或可执行文件。
    Path(PathBuf),
    /// `ssh://[user@]host[:port]` 远程会话链接。
    SshUrl(String),
}

/// 滚动条状态占位类型（满足 `tab.rs` 字段签名）。
#[derive(Debug, Default)]
pub(crate) struct Scrollbars;

/// 光标闪烁状态（`visible` 字段名对齐 `winc-app` 供零拷贝挂载的 `grid.rs` 直接访问）。
#[derive(Debug)]
pub(crate) struct Blink {
    /// 当前周期内光标是否可见。
    pub(crate) visible: bool,
    /// 下次光标翻转时刻。
    pub(crate) at: Instant,
    /// 下一帧是否仅因光标闪烁翻转触发。
    pub(crate) only_redraw: bool,
    /// 上一次完整帧记录的闪烁光标逻辑矩形（含 1px 抗锯齿外扩）。
    pub(crate) rects: std::cell::RefCell<Vec<Rect>>,
}

/// 渲染热路径复用的文本/标识符/标记临时缓冲。
#[derive(Debug, Default)]
pub(crate) struct ScratchState {
    /// 渲染热路径复用的单缓冲文本暂存区（消除逐帧 `format!()` 临时堆分配）。
    pub(crate) text: std::cell::RefCell<String>,
    /// 绘制 `draw_panes` 时复用的窗格 ID 临时缓冲。
    pub(crate) pane_ids: Vec<u16>,
    /// 绘制 `draw_header_tabs` 时复用的标签宽度临时缓冲。
    pub(crate) tab_names: Vec<f32>,
    /// 绘制 `draw_pane` 时复用的行内选区/查找标记临时缓冲。
    pub(crate) marks: Vec<(usize, usize, cpui_render::Color)>,
}

/// 输入法单行输入框组字状态（字段名对齐 `winc-app` 供零拷贝挂载的 `view/fields.rs` 直接访问）。
#[derive(Debug, Default)]
pub(crate) struct ImeState {
    /// 单行输入框（查找、重命名、设置搜索）输入法组字文本。
    pub(crate) field_preedit: String,
    /// 终端输入法组字文本。
    pub(crate) preedit: String,
    /// 终端组字内光标字节范围。
    pub(crate) preedit_cursor: Option<(usize, usize)>,
    /// 当前输入法候选框锚点。
    pub(crate) cursor: Option<Rect>,
    /// 上次提交给系统的候选框锚点。
    pub(crate) last_cursor: Option<Rect>,
    /// 上次提交给系统的输入法启停状态。
    pub(crate) allowed: Option<bool>,
    /// 上次同步 XIM 时的焦点目标（用于切换输入框时重置 XIM 上下文）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) last_focus: Option<Focus>,
}


/// 待新建的终端会话请求。
#[derive(Debug, Clone)]
pub(crate) struct PendingSpawn {
    pub id: Option<u16>,
    pub cwd: Vec<u8>,
    pub split_into: Option<(u16, SplitAxis)>,
    pub shell: Option<(String, Vec<String>)>,
    pub tag: Option<String>,
    pub env: Vec<(String, String)>,
    pub ssh_session: Option<paste::SshSession>,
}

/// 网格左侧留给命令块色带的留白（逻辑像素）。
const GUTTER: f32 = 14.0;

/// 按百分比缩放终端字体行高（`90..=160`）。
fn apply_terminal_line_height(fonts: &mut ViewFonts, percent: u8) {
    let pct = f32::from(percent.clamp(90, 160));
    fonts.terminal_line_height = (fonts.terminal_line_height * pct / 100.0).round().max(8.0);
}
/// 分隔线两侧可拖动热区（逻辑像素）。
const SPLIT_GRIP: f32 = 4.0;
/// 默认回滚缓冲行数。
const SCROLLBACK: u32 = 10_000;
/// 单次输入消息上限（1 MiB）。
const INPUT_CHUNK: usize = 1 << 20;
/// 默认最低对比度保护。
const MINIMUM_CONTRAST: f32 = 3.0;
/// 一次最多向辅助进程请求的历史行数。
const REQUEST_LINES: u64 = 10_000;
/// 双击/三击判定最大间隔。
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// 查找条宽度（逻辑像素）。
const FIND_W: f32 = 384.0;
/// 首次查找的时间片预算（3 ms，保证按键输入零卡顿）。
const FIRST_FIND_SLICE: Duration = Duration::from_millis(3);
/// 后续每帧增量查找的时间片预算（8 ms）。
const FIND_SLICE: Duration = Duration::from_millis(8);
/// 终端新输出触发查找刷新的防抖间隔（250 ms）。
const FIND_REFRESH: Duration = Duration::from_millis(250);
/// 光标闪烁半周期（与 Winc 一致）。
const BLINK: Duration = Duration::from_millis(530);
/// 窗口大小或位置变化后延迟记录的时长（与 Winc `FRAME_SETTLE` 一致，避开 macOS 缩放动画中间帧）。
const FRAME_SETTLE: Duration = Duration::from_millis(500);
/// 会话状态变更后延迟防抖写回 `state.json` 的时长（防强杀/断电丢失工作区）。
const STATE_SAVE_DELAY: Duration = Duration::from_millis(1500);
/// 配置与偏好变更后延迟防抖写回 `config.json` 的时长（合并连续缩放/步进点击）。
const CONFIG_SAVE_DELAY: Duration = Duration::from_millis(400);
/// 按钮悬停工具提示淡入淡出时长（与 Winc 一致）。
pub(crate) const TOOLTIP_FADE: Duration = Duration::from_millis(120);
/// 外部 Agent 写入窗格后的边框与角标高亮持续时长。
pub(crate) const EXTERNAL_WRITE_FLASH: Duration = Duration::from_millis(1400);
/// 终端响铃（BEL）视觉闪烁持续时长。
pub(crate) const BELL_FLASH: Duration = Duration::from_millis(220);

type TooltipEntry = (Rect, Cow<'static, str>, Option<Cow<'static, str>>);
type LeavingTooltip = (Rect, Cow<'static, str>, Option<Cow<'static, str>>, Instant);

/// 悬停工具提示状态（延迟显示、淡入与离开淡出，与 Winc 一致）。
#[derive(Debug, Default)]
pub(crate) struct TooltipState {
    /// 当前悬停在可提示目标上的开始时刻。
    pub(crate) since: Option<Instant>,
    /// 是否已越过延迟并进入显示状态。
    pub(crate) shown: bool,
    /// 上一帧记录的正在显示的提示 `(锚点矩形, 文案, 快捷键)`，用于离开时淡出。
    pub(crate) last: Option<TooltipEntry>,
    /// 离开后正在淡出的提示 `(锚点矩形, 文案, 快捷键, 开始淡出时刻)`。
    pub(crate) leaving: Option<LeavingTooltip>,
}

/// 键盘焦点位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    /// 终端网格。
    Terminal,
    /// 右上角查找条输入框。
    Find,
    /// 命令面板浮层输入框（`⇧⌘P` / `⌘P` / `⇧⌘F`）。
    CommandPalette,
    /// 顶栏标签重命名输入框。
    Rename,
    /// 设置浮层左侧搜索框。
    SettingsSearch,
    /// 设置页「hc 路径」输入框。
    SettingsHcPath,
    /// 设置页「附加 CLI 参数」输入框。
    SettingsAgentArgs,
    /// 设置页「自定义 Agent」表单名称输入框。
    SettingsCustomAgentName,
    /// 设置页「自定义 Agent」表单启动命令输入框。
    SettingsCustomAgentCommand,
    /// 设置页「自定义 Agent」表单行内模板输入框。
    SettingsCustomAgentTemplate,
    /// 设置页快捷键录制态（关闭 IME 并暂停菜单/全局热键）。
    ShortcutRecord,
    /// Agent 状态总览面板底部快速回复框。
    AgentPanel,
    /// 终端命令行内 `?` / `？` 无交互 Agent 快捷指令输入态。
    InlineAgent,
}

/// 顶栏或终端浮层可点击命中项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderHit {
    /// 第 `usize` 个标签。
    Tab(usize),
    /// 第 `usize` 个标签的关闭按钮。
    Close(usize),
    /// 第 `usize` 个已固定标签的取消固定按钮。
    Unpin(usize),
    /// 新建标签按钮 `+`。
    New,
    /// 顶栏右侧「连接至…」SSH 目标下拉按钮。
    ConnectMenu,
    /// 顶栏右侧 Agent 状态总览面板按钮。
    AgentPanel,
    /// 非 macOS 自绘窗口控制按钮（菜单 / 最小化 / 最大化 / 关闭）。
    #[cfg(not(target_os = "macos"))]
    WinControl(crate::linux_chrome::WindowControl),
    /// 窗格右上角的锁定状态指示点（点击解锁指定窗格）。
    LockPane(u16),
    /// 窗格右上角浮动工具栏：向右拆分指定窗格。
    PaneSplitRight(u16),
    /// 窗格右上角浮动工具栏：向下拆分指定窗格。
    PaneSplitDown(u16),
    /// 窗格右上角浮动工具栏：放大或还原指定窗格。
    PaneZoom(u16),
    /// 窗格右上角浮动工具栏：关闭指定窗格。
    PaneClose(u16),
    /// 顶栏广播输入状态胶囊按钮。
    BroadcastInput,
    /// 顶栏右侧「显示所有命令」按钮（闪电图标）。
    ShowCommands,
    /// 终端退出后的「重新启动」按钮。
    Restart,
    /// 查找条搜索历史下拉按钮。
    FindHistory,
    /// 查找条上一处。
    FindPrev,
    /// 查找条下一处。
    FindNext,
    /// 关闭查找条。
    FindClose,
    /// 查找选项：区分大小写 `Aa`。
    FindCase,
    /// 查找选项：全字匹配 `ab`。
    FindWord,
    /// 查找选项：正则表达式 `.*`。
    FindRegex,
    /// 查找条主体。
    FindBar,
    /// 右上角 Toast 卡片主体（吞掉悬停与点击，避免穿透到底层窗格工具栏或终端）。
    Toast,
    /// 关闭底部浮动错误提示条的按钮。
    DismissError,
    /// 点击右上角 Toast 操作按钮（如前往更新）。
    ErrorAction,
    /// 取消正在进行的 SSH 远端文件上传。
    CancelUpload,
    /// 命令面板（`/` 全局查找模式）：区分大小写 `Aa`。
    PaletteCase,
    /// 命令面板（`/` 全局查找模式）：全字匹配 `ab`。
    PaletteWord,
    /// 命令面板（`/` 全局查找模式）：正则表达式 `.*`。
    PaletteRegex,
    /// 命令面板：输入框。
    PaletteField,
    /// 命令面板：第 `usize` 条命中结果行。
    PaletteRow(usize),
    /// 命令面板：卡片主体（吞掉点击与悬停）。
    PaletteCard,
    /// 命令面板：背景遮罩（点击关闭浮层）。
    PaletteBackdrop,
    /// 顶栏右侧「新建 Agent 终端」下拉菜单按钮。
    NewAgentTab,
    /// 终端行内 Agent 快捷指令胶囊：输入框区域。
    InlineAgentField,
    /// 终端行内 Agent 快捷指令胶囊：点击 Agent 图标/标识切换下一个已安装 Agent。
    InlineAgentCycle,
    /// 终端行内 Agent 快捷指令胶囊：在「续接上次对话」与「新对话」间切换。
    InlineAgentContinue,
    /// 终端行内 Agent 快捷指令胶囊：卡片本体（吞掉点击避免穿透）。
    InlineAgentCard,
}

/// 正在进行的鼠标拖动。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Drag {
    None,
    /// 在终端内拖选文字。
    Select,
    /// 拖动第 `usize` 条拆分分隔线。
    Split(usize),
    /// 拖动右侧滚动条滑块（支持终端、设置页、Agent 边栏、确认/日志弹窗与全局查找列表）。
    Scrollbar {
        target: geometry::ScrollbarTarget,
        grab: f32,
    },
    /// 拖动顶栏标签交换顺序。
    Tab {
        /// 当前正在拖动的标签下标。
        index: usize,
        /// 按下鼠标时的水平坐标（用于区分点击与拖动）。
        origin_x: f32,
        /// 鼠标按下位置距标签左沿的偏移。
        grab_offset: f32,
        /// 是否已越过拖动阈值进入拖动状态。
        active: bool,
    },
    /// 拖动左侧 Agent 总览边栏右边缘调整宽度（参考 Winc `Drag::Panel`）。
    AgentSidebar {
        /// 按下鼠标时的水平坐标。
        start_x: f32,
        /// 开始拖动时的边栏宽度。
        start_width: f32,
    },
    /// 终端程序开启了鼠标上报，按住按钮拖动。
    TermMouse(TermButton),
    /// 在单行输入框（查找、标签重命名、设置搜索）内拖选文字。
    Field,
}

/// 向辅助进程请求历史行的用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReqKind {
    View,
    Copy,
    Find,
    CopyBlockOutput(u32),
}

/// 正在通过 IPC 事件驱动等待窗格状态变化的请求。
pub(crate) struct IpcWaiter {
    pane: u16,
    until: crate::ipc::WaitCondition,
    baseline_block_id: Option<u32>,
    deadline: Instant,
    reply: std::sync::mpsc::Sender<String>,
}

/// 触发 IPC 等待者唤醒的窗格事件类型。
#[derive(Debug, Clone, Copy)]
enum WaitEvent {
    Status,
    Frame,
    Blocks,
    Exited,
    Disconnected,
    Closed,
}

/// 连击状态记录。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Click {
    at: Instant,
    x: f32,
    y: f32,
    count: u8,
}

/// 终端 `⌘+点击` 链接的打开目标（URL、本地文件/目录路径或 SSH 远端文件路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    /// OSC 8 或纯文本 URL。
    Url(String),
    /// 本地文件或目录路径，可附带 `:行[:列]` 定位信息。
    LocalPath {
        path: PathBuf,
        line: Option<u32>,
        col: Option<u32>,
    },
    /// SSH 窗格内的远端文件路径（点击时按需复用 `ControlMaster` 拉取并本地预览）。
    RemotePath {
        pane_id: u16,
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

/// 鼠标按住 `⌘` 悬停的链接信息（支持折行多段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HoveredLink {
    pub tab: u16,
    pub spans: Vec<(u64, usize, usize)>,
    pub label: String,
    pub target: LinkTarget,
}

/// 键盘 Hint 模式下识别到的单个可见链接/路径候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkHint {
    pub label: String,
    pub line_no: u64,
    pub start_col: usize,
    pub target: LinkTarget,
    pub raw: String,
}

/// 键盘 URL/路径 Hint 模式状态。
#[derive(Debug, Clone)]
pub(crate) struct LinkHintState {
    pub pane_id: u16,
    pub hints: Vec<LinkHint>,
    pub input: String,
}

/// 终端回滚查找状态。
pub(crate) struct TermFind {
    pub tab: u16,
    pub field: TextField,
    pub chunks: Vec<(u64, Vec<(String, bool)>)>,
    pub loaded: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub invalid: bool,
    pub matches: Vec<(Point, Point)>,
    pub current: Option<usize>,
    pub matcher: Option<TextSearch>,
    pub scan: Option<u64>,
    pub immutable_end: u64,
    pub stale: bool,
    pub refreshed: Option<Instant>,
    pub restore_match: Option<(Point, Point)>,
}

/// 全局查找单条命中记录（跨标签页 / 跨窗格，供命令面板 `/` 模式复用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlobalFindHit {
    pub tab_idx: usize,
    pub pane_id: u16,
    pub tab_label: String,
    pub line_no: u64,
    pub start_col: usize,
    pub end_col: usize,
    pub preview: String,
}

/// 轻量字体度量快照（避免依赖 `cpui_render::Metrics` 的 `#[non_exhaustive]` 构造限制，支持窗口挂载前零开销占位）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub x_height: f32,
    pub cap_height: f32,
}

impl From<Metrics> for FontMetrics {
    fn from(m: Metrics) -> Self {
        Self {
            ascent: m.ascent,
            descent: m.descent,
            x_height: m.x_height,
            cap_height: m.cap_height,
        }
    }
}

/// 字体度量缓存。
pub(crate) struct TextMetrics {
    /// 界面字体度量。
    pub ui: FontMetrics,
    /// 终端等宽字体度量。
    pub terminal: FontMetrics,
    /// 终端单格宽度（逻辑像素）。
    pub terminal_cell: f32,
}

impl TextMetrics {
    /// 窗口挂载前使用的零开销估算占位度量，避免 `TincApp::new()` 在拿不到真实 DPI 前提前做一次冗余字形测量；
    /// `attach_window()` 在创建渲染器后立即调用 [`TincApp::measure_fonts`] 按真实缩放比例测量一次。
    pub(crate) fn placeholder(sizes: &ViewFonts) -> Self {
        let ui_size = sizes.ui.max(1.0);
        let term_size = sizes.terminal.max(1.0);
        let term_cell = (term_size * 0.6).max(1.0);
        Self {
            ui: FontMetrics {
                ascent: ui_size * 0.8,
                descent: ui_size * 0.2,
                x_height: ui_size * 0.5,
                cap_height: ui_size * 0.7,
            },
            terminal: FontMetrics {
                ascent: term_size * 0.8,
                descent: term_size * 0.2,
                x_height: term_size * 0.5,
                cap_height: term_size * 0.7,
            },
            terminal_cell: term_cell,
        }
    }

    /// 按当前字号与渲染缩放比例计算字体度量；终端字符格宽对齐到整数物理像素（[`Metrics::on_pixel_grid`]）。
    pub(crate) fn of(fonts: &FontSystem, sizes: &ViewFonts, scale: f32) -> Self {
        let terminal = fonts
            .metrics(Font::new(TERMINAL_FONT, sizes.terminal))
            .on_pixel_grid(scale);
        Self {
            ui: FontMetrics::from(fonts.metrics(Font::ui(sizes.ui))),
            terminal: FontMetrics::from(terminal),
            terminal_cell: terminal.cell.max(1.0),
        }
    }
}

/// Toast 通知级别（替代基于文案前缀的字符串猜测，确保图标与多语言显示准确）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NoticeLevel {
    #[default]
    Error,
    Warning,
    Success,
    Info,
}

/// 右上角 Toast 的业务来源标记（避免异步更新进度与日志加载 Toast 互相覆盖或误绘进度条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NoticeTag {
    #[default]
    Default,
    UpdateDownload,
    LoadingReleaseNotes,
}

/// 右上角 Toast 操作按钮的语义动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToastActionKind {
    /// 在默认浏览器中打开链接。
    OpenUrl(String),
    /// 弹出新版本更新内容与下载确认浮层。
    ShowUpdateNotes {
        version: String,
        release_url: String,
        notes: Option<String>,
    },
    /// 重启已就地替换的 `.app` 并退出当前进程。
    RelaunchApp(PathBuf),
    /// 打开「设置 → 集成」页面（用于升级后提示更新 `/usr/local/bin/tinc`）。
    OpenIntegrationSettings,
    /// 用户确认后将 OSC 52 请求的文本写入系统剪贴板。
    WriteClipboard(String),
    /// 一次性引导：将终端后端切换为 `herdr-core` 以便关窗/升级后保活。
    EnableHcBackend,
}

/// 右上角 Toast 附带的可选操作按钮。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToastAction {
    pub label: String,
    pub kind: ToastActionKind,
}

type LeavingToast = (String, NoticeLevel, Option<ToastAction>, Instant);

/// 待后台读取的崩溃回放：读完再发 Spawn，避免首帧前在主线程阻塞磁盘读。
pub(crate) struct PendingReplaySpawn {
    pub(crate) spawn: ToHelper,
    pub(crate) welcome: Vec<u8>,
}

/// Tinc 单窗口状态：只保留终端主窗口必需字段。
pub struct TincApp {
    /// 共享主题、配色、字体与文本度量等外观状态（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) theme_state: Box<ThemeState>,
    /// 窗口句柄、渲染器、字体系统、剪贴板与外壳桥接等宿主依赖（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) window_host: Box<WindowHost>,
    /// Tinc 独立用户配置（`config.json`）。
    pub config: Box<Config>,
    /// 当前键盘焦点。
    pub(crate) focus: Focus,
    /// 光标闪烁可见状态与翻转时刻（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) blink: Box<Blink>,
    /// 终端与单行输入框的输入法组字/候选框状态（装箱以缩小 `TincApp` 常驻体积）。
    pub(crate) ime: Box<ImeState>,
    /// 设置浮层状态（仅设置窗口或打开设置时活跃，装箱以减小普通终端窗口常驻内存）。
    pub(crate) settings: Box<settings::SettingsUi>,

    /// `tinc-pty` 传输客户端与同窗混排守护进程连接池（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) transport_state: Box<TransportState>,
    /// 鼠标指针/拖动/连击/缩放蓄力等输入交互状态（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) pointer: Box<PointerState>,

    /// 终端标签、嵌套分屏布局树与当前活动标签（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) tabs_state: Box<TabsState>,




    /// Tinc 独立交互偏好与当前生效快捷键查找表（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) prefs_state: Box<PreferenceState>,

    /// Agent 面板节流、批准冷却、SSH 拖入批次与跨窗口/主机菜单缓存等辅助运行时状态（装箱收敛字段并缩小 `TincApp` 体积）。
    pub(crate) runtime_caches: Box<RuntimeCaches>,


}

/// 独立设置窗口在指定缩放倍数下的最小尺寸（逻辑像素，对齐 Winc `647ecbb58`）。
pub(crate) fn settings_window_min(zoom: f32) -> (f64, f64) {
    let zoom = f64::from(zoom);
    ((660.0 * zoom).round(), (480.0 * zoom).round())
}

/// 已公开给 macOS 辅助功能接口的选区标识（与 Winc `selected::Picked` 一致）。
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublishedSelection {
    Nothing,
    Terminal { id: u16, from: Point, to: Point },
    Field { focus: Focus, len: usize, start: usize, end: usize },
}

/// 创建 [`TincApp`] 窗口实例所需的初始化参数包。
pub(crate) struct TincAppInit {
    pub(crate) window_key: u32,
    /// 创建时外壳当前的设置版本号。
    pub(crate) settings_rev: u64,
    pub(crate) config: Config,
    pub(crate) themes: Arc<Themes>,
    pub(crate) font_system: FontSystem,
    pub(crate) wake: Arc<dyn Fn() + Send + Sync>,
    pub(crate) shell: crate::shell::ShellBridge,
    pub(crate) restore_state: Option<state::SavedWindow>,
    pub(crate) shared_state: state::SharedUiState,
    pub(crate) shells: Vec<ShellChoice>,
    pub(crate) prefs: settings::TincPrefs,
    pub(crate) hc_config: hc::HcConfig,
    pub(crate) hc_available: bool,
    pub(crate) is_settings_window: bool,
    pub(crate) prewarmed_client: Option<helper::PtyTransport>,
    pub(crate) prewarm_pending: bool,
}

// 直接零拷贝挂载的 vendor `view` 源码仍以 `app.palette` / `app.fonts` / `app.metrics` 访问;
// 将外观状态集中到 `ThemeState` 后，用 Deref 保持这些字段读取路径不变。
impl std::ops::Deref for TincApp {
    type Target = ThemeState;

    fn deref(&self) -> &Self::Target {
        &self.theme_state
    }
}

impl std::ops::DerefMut for TincApp {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.theme_state
    }
}

impl TincApp {

    /// 按需懒初始化系统剪贴板句柄，避免在冷启动首帧前触碰剪贴板服务。
    pub(super) fn clipboard_mut(&mut self) -> Option<&mut Clipboard> {
        if self.window_host.clipboard.is_none() {
            self.window_host.clipboard = Clipboard::new().ok();
        }
        self.window_host.clipboard.as_mut()
    }

    /// 同步系统窗口四角圆角半径（macOS 读取系统圆角，Wayland 浮动窗为 `12px`，最大化/全屏或 X11 为 `0`），
    /// 供岛屿卡片计算同心圆角与 Wayland 客户端圆角裁剪。
    pub(crate) fn sync_window_corners(&mut self) {
        self.window_host.window_geometry.corner_radii = match &self.window_host.window {
            Some(window) if window.fullscreen().is_some() => [0.0; 4],
            #[cfg(target_os = "macos")]
            Some(window) => crate::macos::window_corner_radii(window),
            #[cfg(all(unix, not(target_os = "macos")))]
            Some(_) if self.uses_wayland_rounded_corners() => {
                [crate::wayland_shadow::WAYLAND_CORNER_RADIUS; 4]
            }
            _ => [0.0; 4],
        };
    }

    /// 窗口移动或改变大小后调用（对齐 Winc `window_frame_changed`）。
    pub fn window_frame_changed(&mut self) {
        self.sync_window_corners();
        if cfg!(windows) {
            self.note_window_frame();
            self.mark_state_dirty();
        } else {
            self.runtime_caches.timers.frame_due = Some(Instant::now() + FRAME_SETTLE);
        }
    }

    /// 窗口位置变化处理。
    pub fn on_moved(&mut self) {
        self.pointer.title_click = None;
        self.refresh_frame_interval();
        self.refresh_minimized();
        self.window_frame_changed();
    }

    /// 记录窗口当前实际逻辑大小和位置（对齐 Winc `note_window_frame`，不受 `ui_zoom` 影响）。
    fn note_window_frame(&mut self) {
        let Some(window) = &self.window_host.window else {
            return;
        };
        if window.is_minimized() == Some(true)
            || window.is_maximized()
            || window.fullscreen().is_some()
        {
            return;
        }
        let inner = window.inner_size();
        let scale = window.scale_factor();
        if f64::from(inner.width) + 1.0 < state::MIN_WIDTH * scale
            || f64::from(inner.height) + 1.0 < state::MIN_HEIGHT * scale
        {
            return;
        }
        let size = inner.to_logical::<f64>(scale);
        let at = window.outer_position().ok();
        self.window_host.window_geometry.window_frame = Some(WindowFrame {
            position: at.map(|p| (f64::from(p.x), f64::from(p.y))),
            width: size.width,
            height: size.height,
            scale,
            maximized: false,
        });
    }

    /// 返回窗口此刻应保存的大小、位置与最大化状态（对齐 Winc `window_frame_now`）。
    fn window_frame_now(&mut self) -> Option<WindowFrame> {
        if self.config.restore_window == Some(false) {
            return None;
        }
        if self.runtime_caches.timers.frame_due.take().is_some() || self.window_host.window_geometry.window_frame.is_none() {
            self.note_window_frame();
        }
        let window = self.window_host.window.as_ref()?;
        let maximized = window.is_maximized();
        let frame = match self.window_host.window_geometry.window_frame {
            Some(frame) => frame,
            // 窗口初始即为最大化且尚未记录正常大小时，仍需保存最大化状态。
            None if maximized => WindowFrame {
                position: None,
                width: state::DEFAULT_WIDTH,
                height: state::DEFAULT_HEIGHT,
                scale: window.scale_factor(),
                maximized: true,
            },
            None => return None,
        };
        Some(WindowFrame { maximized, ..frame })
    }

    /// 返回当前焦点的输入法组字文本（供零拷贝挂载的 `view/terminal/grid.rs` 使用）。
    pub(crate) fn preedit_at(&self, target: Focus) -> &str {
        if self.focus == target {
            match target {
                Focus::Terminal => self.ime.preedit.as_str(),
                _ => self.ime.field_preedit.as_str(),
            }
        } else {
            ""
        }
    }

    /// 供 `view::editor::preedit_cursor_x` 调用的组字光标字节位置。
    pub(crate) fn preedit_cursor(&self, preedit: &str) -> Option<usize> {
        self.preedit_cursor_byte(preedit)
    }

    /// 返回组字文本内光标所在的有效 UTF-8 字节位置。
    pub(crate) fn preedit_cursor_byte(&self, preedit: &str) -> Option<usize> {
        let (_, end) = self.ime.preedit_cursor?;
        let mut at = end.min(preedit.len());
        while at > 0 && !preedit.is_char_boundary(at) {
            at -= 1;
        }
        Some(at)
    }

    /// 统一变更焦点并核对输入框状态，避免焦点与打开的输入框失步（对齐 Winc `a0dc982f`）。
    pub(crate) fn set_focus(&mut self, focus: Focus) {
        if self.focus != focus {
            self.focus = focus;
            self.ime.preedit.clear();
            self.ime.preedit_cursor = None;
            self.ime.field_preedit.clear();
        }
        self.settle_focus();
    }

    /// 核对焦点与输入框的一致性：焦点移走时收尾标签改名框与快捷键录制态，输入框已关闭时把焦点交还终端。
    pub(crate) fn settle_focus(&mut self) {
        if self.tabs_state.search_state.rename.is_some() && self.focus != Focus::Rename {
            self.finish_rename(true);
        }
        if self.settings.recorder.is_some() && self.focus != Focus::ShortcutRecord {
            self.cancel_shortcut_recording();
        }
        if let Some(pane_id) = self.tabs_state.agent_panel.inline_agent.active.as_ref().map(|p| p.pane_id) {
            if self.pane_by_id(pane_id).is_none() {
                self.tabs_state.agent_panel.inline_agent.active = None;
            } else if self.tabs_state.tabs.get(self.tabs_state.active).is_none_or(|t| t.id != pane_id) {
                self.stash_inline_agent_for_switch();
            }
        }
        let stale = match self.focus {
            Focus::Terminal => false,
            Focus::Rename => self.tabs_state.search_state.rename.is_none(),
            Focus::Find => self.tabs_state.search_state.find.is_none(),
            Focus::CommandPalette => self.tabs_state.search_state.command_palette.is_none(),
            Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs => !self.settings.open,
            Focus::SettingsCustomAgentName
            | Focus::SettingsCustomAgentCommand
            | Focus::SettingsCustomAgentTemplate => {
                !self.settings.open || !self.settings.custom_agent_form.open
            }
            Focus::ShortcutRecord => !self.settings.open || self.settings.recorder.is_none(),
            Focus::AgentPanel => !self.tabs_state.agent_panel.open,
            Focus::InlineAgent => self.tabs_state.agent_panel.inline_agent.active.is_none(),
        };
        if stale {
            self.focus = Focus::Terminal;
            self.ime.preedit.clear();
            self.ime.preedit_cursor = None;
            self.ime.field_preedit.clear();
        }
    }

    /// 重置光标闪烁周期，使光标立即可见。
    fn reset_blink(&mut self) {
        self.blink.visible = true;
        self.blink.at = Instant::now() + BLINK;
    }

    /// 当前焦点是否接受输入法输入（无弹窗且处于活跃终端或单行输入框）。
    pub(super) fn takes_ime(&self) -> bool {
        if self.window_host.confirm.is_some() {
            return false;
        }
        if self.settings.open {
            return matches!(
                self.focus,
                Focus::SettingsSearch
                    | Focus::SettingsHcPath
                    | Focus::SettingsAgentArgs
                    | Focus::SettingsCustomAgentName
                    | Focus::SettingsCustomAgentCommand
                    | Focus::SettingsCustomAgentTemplate
            );
        }
        match self.focus {
            Focus::Find => self.tabs_state.search_state.find.is_some(),
            Focus::CommandPalette => self.tabs_state.search_state.command_palette.is_some(),
            Focus::Rename => self.tabs_state.search_state.rename.is_some(),
            Focus::InlineAgent => self.tabs_state.agent_panel.inline_agent.active.is_some(),
            Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs
            | Focus::SettingsCustomAgentName
            | Focus::SettingsCustomAgentCommand
            | Focus::SettingsCustomAgentTemplate
            | Focus::ShortcutRecord
            | Focus::AgentPanel => false,
            Focus::Terminal => self
                .tabs_state.tabs
                .get(self.tabs_state.active)
                .is_some_and(|t| t.ended.is_none() && !self.window_host.flags.crashed),
        }
    }

    /// 返回当前持有焦点的单行输入框可变引用（查找、标签重命名、设置搜索）。
    pub(super) fn focused_field_mut(&mut self) -> Option<&mut TextField> {
        match self.focus {
            Focus::Find => self.tabs_state.search_state.find.as_mut().map(|f| &mut f.field),
            Focus::CommandPalette => self.tabs_state.search_state.command_palette.as_mut().map(|p| &mut p.field),
            Focus::Rename => self.tabs_state.search_state.rename.as_deref_mut().map(|(_, f)| f),
            Focus::InlineAgent => self.tabs_state.agent_panel.inline_agent.active.as_mut().map(|p| &mut p.field),
            Focus::SettingsSearch => self.settings.open.then_some(&mut self.settings.search),
            Focus::SettingsHcPath => self.settings.open.then_some(&mut self.settings.hc_path),
            Focus::SettingsAgentArgs => {
                self.settings.open.then_some(&mut self.settings.agent_extra_args)
            }
            Focus::SettingsCustomAgentName => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&mut self.settings.custom_agent_form.name),
            Focus::SettingsCustomAgentCommand => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&mut self.settings.custom_agent_form.command),
            Focus::SettingsCustomAgentTemplate => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&mut self.settings.custom_agent_form.inline_template),
            Focus::Terminal | Focus::ShortcutRecord | Focus::AgentPanel => None,
        }
    }

    /// 设置新版本首次启动时待写入活动终端窗格的帮助输出。
    pub(crate) fn set_welcome_help_replay(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.tabs_state.session_lifecycle.welcome_replay = Some((None, bytes));
        }
    }

    /// 取出待写入指定窗格的新版本欢迎帮助输出（若绑定了其他窗格则保留不消费）。
    pub(super) fn take_welcome_replay_for(&mut self, pane_id: u16) -> Vec<u8> {
        let matches = self
            .tabs_state.session_lifecycle.welcome_replay
            .as_ref()
            .is_some_and(|(target, _)| target.is_none_or(|id| id == pane_id));
        if matches {
            self.tabs_state.session_lifecycle.welcome_replay
                .take()
                .map_or_else(Vec::new, |(_, bytes)| bytes)
        } else {
            Vec::new()
        }
    }

    /// 按当前字号与渲染缩放比例重新测量字体度量；字号、字体或缩放比例变化后调用。
    fn measure_fonts(&mut self) {
        let scale = self.window_host.renderer.as_ref().map_or(1.0, |renderer| renderer.scale());
        self.theme_state.metrics = TextMetrics::of(&self.window_host.font_system, &self.theme_state.fonts, scale);
        self.runtime_caches.render_cache.text_cache.borrow_mut().clear();
    }

    /// 窗口尺寸变化处理。
    pub fn on_resized(&mut self) {
        self.refresh_minimized();
        if self.is_minimized() {
            self.set_display_link_running(false);
        }
        self.refresh_frame_interval();
        self.window_frame_changed();
        #[cfg(all(unix, not(target_os = "macos")))]
        self.apply_window_appearance();
        self.place_traffic_lights();
        let rescaled = self.window_host.renderer.as_mut().is_some_and(|renderer| {
            let before = renderer.scale();
            renderer.resize();
            self.window_host.window_geometry.window_size = renderer.logical_size();
            renderer.scale() != before
        });
        if rescaled {
            self.measure_fonts();
        }
        self.settings.invalidate_backdrop();
        self.sync_terminal_sizes();
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.request_redraw();
    }

    /// 按档位（[`settings::ZOOM_STEPS`]）放大或缩小整个窗口（`up` 为 `Some(true)` 时放大，
    /// `Some(false)` 时缩小，`None` 时还原为 100%），改动立即生效并写回配置。
    fn step_zoom(&mut self, up: Option<bool>) {
        let current = self.config.ui_zoom.unwrap_or(100);
        let next = match up {
            Some(true) => settings::ZOOM_STEPS.into_iter().find(|&zoom| zoom > current),
            Some(false) => settings::ZOOM_STEPS
                .into_iter()
                .rev()
                .find(|&zoom| zoom < current),
            None => Some(100),
        };
        let Some(next) = next else {
            return;
        };
        if next == current {
            return;
        }
        self.config.ui_zoom = (next != 100).then_some(next);
        self.save_config();
    }

    /// 按 1pt 步进放大或缩小终端字号（范围 `8..=32`），改动立即生效并写回配置。
    pub(super) fn step_terminal_font_size(&mut self, up: bool) {
        let current = self.config.terminal_size.unwrap_or(crate::theme::CODE_FONT);
        let next = if up {
            (current + 1.0).min(32.0)
        } else {
            (current - 1.0).max(8.0)
        };
        if (next - current).abs() < 0.01 {
            return;
        }
        self.config.terminal_size = Some(next);
        self.save_config();
    }

    /// 处理窗口焦点变化。
    pub fn on_focus(&mut self, focused: bool) {
        self.window_host.flags.focused = focused;
        self.refresh_minimized();
        self.settings.invalidate_backdrop();
        if !focused {
            self.cancel_shortcut_recording();
            self.ime.field_preedit.clear();
            self.pointer.input_state.option_side = (false, false);
            self.pointer.input_state.modifiers = ModifiersState::empty();
            self.pointer.drag = Drag::None;
            self.runtime_caches.timers.auto_scroll_at = None;
            self.pointer.deferred_header_hit = None;
            self.pointer.deferred_confirm_hit = None;
            self.pointer.wheel_zoom_acc = 0.0;
            self.pointer.wheel_zooming = false;
            self.pointer.pinch_acc = 0.0;
            self.dismiss_tooltip();
            self.clear_main_hover();
            self.dismiss_popover(false);
            self.tabs_state.agent_panel.hover = None;
            self.tabs_state.header_state.hover_state.hover_link_key = None;
            self.update_cursor_icon();
            #[cfg(target_os = "macos")]
            self.withdraw_selection();
        }
        self.reset_blink();
        if focused {
            self.tabs_state.agent_panel.inline_agent.last_window_focus_at = Some(Instant::now());
            if let Some(pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
                self.mark_pane_seen(pane_id);
            }
            if matches!(self.focus, Focus::Terminal | Focus::InlineAgent) {
                self.restore_inline_agent_for_active_pane();
            }
            self.mark_state_dirty();
        } else {
            self.tabs_state.agent_panel.inline_agent.last_window_focus_at = None;
        }
        if let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) {
            let tab_id = tab.id;
            let modes = tab.modes;
            let mut bytes = Vec::new();
            input::focus(focused, modes, &mut bytes);
            if !bytes.is_empty() {
                self.send_to_pane_transport(
                    tab_id,
                    &ToHelper::Input {
                        tab: tab_id,
                        bytes,
                        rest: 0,
                    },
                );
            }
        }
        self.request_redraw();
    }

    /// 选区变化后把选中的内容公开给 macOS 辅助功能接口（查词、朗读、翻译等系统服务）。
    #[cfg(target_os = "macos")]
    pub(super) fn publish_selection(&mut self) {
        if !self.window_host.flags.focused {
            return;
        }
        let picked = self.picked_selection();
        if self.window_host.platform_state.published_selection == Some(picked) {
            return;
        }
        self.window_host.platform_state.published_selection = Some(picked);
        let selected = self.selected_for_accessibility(picked).map(|(range, text)| {
            let getter: crate::macos::SelectedText = Box::new(move || text.clone());
            (range, getter)
        });
        if let Some(window) = &self.window_host.window {
            crate::macos::publish_selection(window, selected);
        }
    }

    /// 窗口失去焦点时撤下已公开的辅助功能选区。
    #[cfg(target_os = "macos")]
    fn withdraw_selection(&mut self) {
        if self.window_host.platform_state.published_selection.take().is_some()
            && let Some(window) = &self.window_host.window
        {
            crate::macos::publish_selection(window, None);
        }
    }

    fn active_text_field(&self) -> Option<&TextField> {
        match self.focus {
            Focus::Find => self.tabs_state.search_state.find.as_ref().map(|f| &f.field),
            Focus::CommandPalette => self.tabs_state.search_state.command_palette.as_ref().map(|p| &p.field),
            Focus::Rename => self.tabs_state.search_state.rename.as_deref().map(|(_, f)| f),
            Focus::InlineAgent => self.tabs_state.agent_panel.inline_agent.active.as_ref().map(|p| &p.field),
            Focus::SettingsSearch => self.settings.open.then_some(&self.settings.search),
            Focus::SettingsHcPath => self.settings.open.then_some(&self.settings.hc_path),
            Focus::SettingsAgentArgs => {
                self.settings.open.then_some(&self.settings.agent_extra_args)
            }
            Focus::SettingsCustomAgentName => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&self.settings.custom_agent_form.name),
            Focus::SettingsCustomAgentCommand => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&self.settings.custom_agent_form.command),
            Focus::SettingsCustomAgentTemplate => (self.settings.open
                && self.settings.custom_agent_form.open)
                .then_some(&self.settings.custom_agent_form.inline_template),
            Focus::Terminal | Focus::ShortcutRecord | Focus::AgentPanel => None,
        }
    }

    #[cfg(target_os = "macos")]
    fn picked_selection(&self) -> PublishedSelection {
        match self.focus {
            Focus::Terminal => {
                let tab = self.tabs_state.tabs.get(self.tabs_state.active);
                match tab.and_then(|t| Some((t.id, t.selection_range()?))) {
                    Some((id, (from, to))) => PublishedSelection::Terminal { id, from, to },
                    None => PublishedSelection::Nothing,
                }
            }
            Focus::Find
            | Focus::CommandPalette
            | Focus::Rename
            | Focus::InlineAgent
            | Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs
            | Focus::SettingsCustomAgentName
            | Focus::SettingsCustomAgentCommand
            | Focus::SettingsCustomAgentTemplate => {
                let Some(field) = self.active_text_field() else {
                    return PublishedSelection::Nothing;
                };
                let (start, end) = field.selection();
                if start < end {
                    PublishedSelection::Field {
                        focus: self.focus,
                        len: field.text().len(),
                        start,
                        end,
                    }
                } else {
                    PublishedSelection::Nothing
                }
            }
            Focus::ShortcutRecord | Focus::AgentPanel => PublishedSelection::Nothing,
        }
    }

    #[cfg(target_os = "macos")]
    fn selected_for_accessibility(&self, picked: PublishedSelection) -> Option<((usize, usize), String)> {
        match picked {
            PublishedSelection::Nothing => None,
            PublishedSelection::Terminal { .. } => {
                let text = self.tabs_state.tabs.get(self.tabs_state.active)?.selected_text_lossy()?;
                let len = text.encode_utf16().count();
                Some(((0, len), text))
            }
            PublishedSelection::Field { start, end, .. } => {
                let field = self.active_text_field()?;
                let full = field.text();
                if end > full.len() || start >= end {
                    return None;
                }
                let selected = field.selected_text().to_owned();
                let loc = full[..start].encode_utf16().count();
                let len = selected.encode_utf16().count();
                Some(((loc, len), selected))
            }
        }
    }
}

#[cfg(test)]
mod tests;
