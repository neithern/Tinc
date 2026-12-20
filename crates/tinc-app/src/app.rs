//! Tinc 单窗口应用状态与完整终端交互逻辑（渲染已拆分至 `crate::view`）。

/// `herdr-core`（`hc`）终端后端集成。
pub mod hc;
/// 轻量级渲染性能采样（由 `TINC_PERF` 环境变量启用）。
mod perf;
mod confirm;
pub(crate) use confirm::{ConfirmAction, ConfirmDialog, ConfirmHit};
pub(crate) mod find;
pub(crate) mod geometry;
mod render_loop;
pub(crate) mod tabs;
mod hc_ops;
pub(crate) mod helper;
use helper::{integration_dir, local_env, os_bytes};
mod keyboard;
mod links;
pub(crate) use links::{open_paths_with_system, open_url};
pub(crate) mod ssh_config;
use ssh_config::{SshUrlSpec, local_ssh_hosts_cached, parse_ssh_url_spec};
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
pub(crate) mod paste;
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

/// 单个终端标签内允许拆分的最大窗格数（同时保证侧栏窗格数正圆角标始终为个位数 2–9）。
pub(crate) const MAX_PANES_PER_TAB: usize = 9;

/// 达到单标签窗格上限时的统一提示文案（快捷键/工具栏 Toast 与 IPC/MCP 错误共用）。
pub(crate) fn max_panes_notice() -> &'static str {
    crate::i18n::tr(
        "单个终端最多支持 9 个窗格",
        "A terminal tab can have at most 9 panes",
    )
}

/// 轻量系统剪贴板文本句柄（macOS 直连 `NSPasteboard`，避免引入 `arboard` 与重复 `objc2-app-kit`）。
pub(crate) struct Clipboard;

impl Clipboard {
    pub(crate) fn new() -> Result<Self, ()> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(())
        }
    }

    pub(crate) fn get_text(&mut self) -> Result<String, ()> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::clipboard_text().ok_or(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(())
        }
    }

    pub(crate) fn set_text(&mut self, text: impl AsRef<str>) -> Result<(), ()> {
        #[cfg(target_os = "macos")]
        {
            if crate::macos::set_clipboard_text(text.as_ref()) {
                Ok(())
            } else {
                Err(())
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = text;
            Err(())
        }
    }
}

use cpui_render::{
    Color, Font, FontSet, FontSpec, FontStack, FontSystem, FontWeight, Metrics, Rect, Renderer,
};
use winc_config::{
    Config, OptionAsMeta, TerminalRightClick, ThemeChoice, WindowFrame, resolve_font_list,
};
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
use winit::window::{CursorIcon, Theme, UserAttentionType, Window};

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
pub enum OpenTarget {
    /// 本地目录、脚本或可执行文件。
    Path(PathBuf),
    /// `ssh://[user@]host[:port]` 远程会话链接。
    SshUrl(String),
}

/// 滚动条状态占位类型（满足 `tab.rs` 字段签名）。
#[derive(Debug, Default)]
pub(crate) struct Scrollbars;

/// 光标闪烁状态（字段名对齐 `winc-app` 供零拷贝挂载的 `grid.rs` 直接访问）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Blink {
    /// 当前周期内光标是否可见。
    pub(crate) visible: bool,
}

/// 输入法单行输入框组字状态（字段名对齐 `winc-app` 供零拷贝挂载的 `view/fields.rs` 直接访问）。
#[derive(Debug, Default)]
pub(crate) struct ImeState {
    /// 单行输入框（查找、重命名、设置搜索）输入法组字文本。
    pub(crate) field_preedit: String,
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
    /// 全局查找浮层输入框（`⇧⌘F`）。
    GlobalFind,
    /// 顶栏标签重命名输入框。
    Rename,
    /// 设置浮层左侧搜索框。
    SettingsSearch,
    /// 设置页「hc 路径」输入框。
    SettingsHcPath,
    /// 设置页「附加 CLI 参数」输入框。
    SettingsAgentArgs,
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
    /// 查找按钮（放大镜）。
    Find,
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
    /// 全局查找浮层：关闭按钮。
    GlobalFindClose,
    /// 全局查找浮层：区分大小写 `Aa`。
    GlobalFindCase,
    /// 全局查找浮层：全字匹配 `ab`。
    GlobalFindWord,
    /// 全局查找浮层：正则表达式 `.*`。
    GlobalFindRegex,
    /// 全局查找浮层：输入框。
    GlobalFindField,
    /// 全局查找浮层：第 `usize` 条命中结果行。
    GlobalFindRow(usize),
    /// 全局查找浮层：卡片主体（吞掉点击与悬停）。
    GlobalFindCard,
    /// 全局查找浮层：背景遮罩（点击关闭浮层）。
    GlobalFindBackdrop,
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
    /// 拖动右侧滚动条滑块。
    Scrollbar,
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
enum ReqKind {
    View,
    Copy,
    Find,
    CopyBlockOutput(u32),
}

/// 正在通过 IPC 事件驱动等待窗格状态变化的请求。
struct IpcWaiter {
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
struct Click {
    at: Instant,
    x: f32,
    y: f32,
    count: u8,
}

/// 终端 `⌘+点击` 链接的打开目标（URL 或本地文件/目录路径）。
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

/// 全局查找单条命中记录（跨标签页 / 跨窗格）。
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

/// 全局查找浮层状态（`⇧⌘F`）。
pub(crate) struct GlobalFindState {
    pub field: TextField,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub invalid: bool,
    pub hits: Vec<GlobalFindHit>,
    pub selected: usize,
    pub scroll: usize,
    pub scroll_acc: f32,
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

/// 右上角 Toast 操作按钮的语义动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToastActionKind {
    /// 在默认浏览器中打开链接。
    OpenUrl(String),
    /// 在应用内下载、校验并安装指定版本更新（失败时回退到 Release 页面）。
    InstallUpdate {
        version: String,
        release_url: String,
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

/// Tinc 单窗口状态：只保留终端主窗口必需字段。
pub struct TincApp {
    /// 窗口编号（由外壳分配，用于 `TINC_WINDOW` 环境变量与 IPC 标识）。
    pub(crate) window_key: u32,
    /// CPUI 渲染器（声明在 `window` 之前，确保析构时先释放渲染层再释放系统窗口；装箱以缩小 `TincApp` 体积并避免每帧 `take()` 拷贝）。
    pub renderer: Option<Box<Renderer>>,
    /// 系统窗口句柄。
    pub window: Option<Arc<Window>>,
    /// 窗口内非阻塞确认浮层（关闭运行中终端、多行粘贴确认）。
    pub(crate) confirm: Option<Box<ConfirmDialog>>,
    /// 字体系统与字形缓存。
    pub font_system: FontSystem,
    /// Tinc 独立用户配置（`config.json`）。
    pub config: Box<Config>,
    /// 上次从文件读写时的配置快照（用于增量写回 `config.json`）。
    saved_config: Box<Config>,
    /// 共享主题列表（内置 + 用户主题）。
    pub(crate) themes: Arc<Themes>,
    /// 当前系统外观是否为深色。
    system_dark: bool,
    /// 当前配色。
    pub palette: Arc<Palette>,
    /// 终端窗格区域配色（按 `terminal.theme` 独立解析，默认为跟随 `palette`）。
    pub terminal_palette: Arc<Palette>,
    /// 字号与行高。
    pub fonts: ViewFonts,
    /// 字体度量。
    pub(crate) metrics: TextMetrics,
    /// 是否需要重绘。
    pub dirty: bool,
    /// 窗口是否持有焦点。
    pub focused: bool,
    /// 窗口渲染逻辑尺寸（已除以 `ui_zoom`，用于界面布局）。
    pub window_size: (f32, f32),
    /// 最近一次稳定记录的窗口逻辑尺寸与位置（不含 `ui_zoom`，对齐 Winc `WindowFrame`）。
    window_frame: Option<WindowFrame>,
    /// 等待窗口大小/位置动画稳定后再记录的截止时刻。
    frame_due: Option<Instant>,
    /// 会话状态变更后的防抖自动保存截止时刻。
    state_save_due: Option<Instant>,
    /// 配置变更后的防抖写回 `config.json` 截止时刻。
    config_save_due: Option<Instant>,
    /// 偏好变更后的防抖写回 `config.json` 截止时刻。
    prefs_save_due: Option<Instant>,
    /// 当前鼠标位置（逻辑像素）。
    pub mouse: (f32, f32),
    /// 当前键盘修饰键状态。
    pub modifiers: ModifiersState,
    /// 当前按住的左/右 Option 键状态（与 Winc 保持一致）。
    option_side: (bool, bool),
    /// 本机探测到的可用 Shell 列表。
    pub(crate) shells: Vec<ShellChoice>,
    /// 本机已安装 AI Agent 的紧凑位掩码缓存（由后台预热或设置页探测同步，仅占 4 字节）。
    pub(crate) installed_agents_mask: u32,
    /// 当前键盘焦点。
    pub(crate) focus: Focus,
    /// 光标闪烁可见状态。
    pub(crate) blink: Blink,
    /// 下次光标翻转时刻。
    blink_at: Instant,
    /// 拖选超出视口上下边界时的下次自动滚动时刻。
    auto_scroll_at: Option<Instant>,
    /// 终端输入法组字文本。
    pub(crate) preedit: String,
    /// 单行输入框输入法组字状态。
    pub(crate) ime: ImeState,
    /// 输入法组字内光标字节范围。
    pub(crate) preedit_cursor: Option<(usize, usize)>,
    /// 上一帧记录的输入法候选框锚点矩形。
    pub(crate) ime_cursor: Option<Rect>,
    /// 上次提交给系统的候选框锚点。
    last_ime_cursor: Option<Rect>,
    /// 上次提交给系统的输入法启停状态。
    ime_allowed: Option<bool>,
    /// 已处理过默认自动折叠的 `dsh-tty` 工具块 `(pane_id, block_id)`，避免覆盖用户手动展开。
    dsh_seen_tool_blocks: std::collections::HashSet<(u16, u32)>,
    /// 设置浮层状态（仅设置窗口或打开设置时活跃，装箱以减小普通终端窗口常驻内存）。
    pub(crate) settings: Box<settings::SettingsUi>,
    /// 顶栏及查找条命中缓存。
    pub(crate) header_hits: Vec<(Rect, HeaderHit)>,
    /// 当前鼠标悬停的顶栏按钮/标签。
    pub(crate) hover: Option<HeaderHit>,
    /// 按钮悬停工具提示状态。
    pub(crate) tooltip: TooltipState,
    /// 当前鼠标悬停的拆分分隔线序号。
    pub(crate) hover_split: Option<usize>,
    /// 当前鼠标悬停的活动标签内窗格 ID（用于显示窗格右上角浮动工具栏）。
    pub(crate) hover_pane: Option<u16>,
    /// 窗格右上角浮动工具栏最近一次滑入的窗格 ID 与时间戳（复用 `popup_enter_motion`）。
    pub(crate) toolbar_entered: Option<(u16, Instant)>,
    /// 窗格右上角浮动工具栏离开时淡出的窗格 ID 与时间戳（复用 `popup_leave_opacity`）。
    pub(crate) toolbar_leaving: Option<(u16, Instant)>,
    /// 当前鼠标悬停的命令块色带序号。
    pub(crate) hover_band: Option<usize>,
    /// 当前鼠标是否悬停在吸顶命令行上。
    pub(crate) hover_sticky: bool,
    /// 当前按住 `⌘` 悬停的链接（OSC 8 或纯文本网址）。
    pub(crate) hover_link: Option<HoveredLink>,
    /// 上一次悬停链接检测的缓存键 `(pane_id, line_no, col, link_mod)`，同格移动直接复用 `hover_link`。
    pub(crate) hover_link_key: Option<(u16, u64, usize, bool)>,
    /// 当前正在进行的拖动。
    pub(crate) drag: Drag,
    /// 标签栏横向滚动量（逻辑像素）。
    pub(crate) tab_scroll: f32,
    /// 标签栏最大横向滚动量（逻辑像素）。
    pub(crate) tab_max_scroll: f32,
    /// 上一帧标签栏可见区域。
    pub(crate) tab_area: Rect,
    /// 上一帧各顶栏标签的绘制矩形（用于拖动排序）。
    pub(crate) tab_rects: Vec<Rect>,
    /// 上次鼠标上报的格子坐标。
    last_mouse_cell: Option<(u16, u16)>,
    /// 连击判定记录。
    last_click: Option<Click>,
    /// 顶栏空白处连击记录（双击缩放）。
    title_click: Option<Instant>,
    /// 左键按在顶栏/浮层一次性动作按钮上时记录的目标（松开仍在同一按钮才触发）。
    deferred_header_hit: Option<HeaderHit>,
    /// 左键按在确认弹窗按钮上时记录的目标（松开仍在同一按钮才触发）。
    deferred_confirm_hit: Option<ConfirmHit>,
    /// `⌘/Ctrl+滚轮` 缩放字号的累积量。
    wheel_zoom_acc: f32,
    /// 当前触控板手势是否从开始即处于字号缩放模式。
    wheel_zooming: bool,
    /// 双指捏合缩放字号的累积相对缩放量。
    pinch_acc: f32,
    /// `tinc-pty` 客户端传输层（直连管道或本地保活守护进程）。
    pub(crate) client: Option<helper::PtyTransport>,
    /// 同窗混排与跨版本守护进程连接池（装箱仅占 8 字节）。
    pub(crate) daemon_pool: Box<helper::DaemonPool>,
    /// `tinc-pty` 握手是否完成。
    pub ready: bool,
    /// 辅助进程是否意外退出（展示重启按钮）。
    pub(crate) crashed: bool,
    /// 已打开的终端标签。
    pub(crate) tabs: Vec<TermTab>,
    /// 与 `tabs` 平行维护的嵌套分屏布局树与单窗格最大化状态。
    pub(crate) split_layouts: Vec<TabLayout>,
    /// 最近关闭的标签工作目录栈（最多保留 10 条，供 `⇧⌘T` 恢复）。
    pub(super) closed_tabs: Vec<Vec<u8>>,
    /// 当前活动标签下标。
    pub active: usize,
    /// 待新建的终端队列。
    pub(crate) pending_spawns: Vec<PendingSpawn>,
    /// 恢复会话时后台标签页的错峰/按需拉起队列（按标签分组，避免多标签同时拉起 Login Shell 造成惊群）。
    deferred_tab_spawns: std::collections::VecDeque<tabs::DeferredTabSpawn>,
    /// 下一个后台标签页错峰拉起的预定时刻。
    deferred_tab_spawn_at: Option<Instant>,
    /// 启动待恢复的单窗口会话（握手完成后应用）。
    restore_state: Option<Box<state::SavedWindow>>,
    /// 新版本首次启动时待写入首个活动终端窗格的 `--help` 欢迎字节流（可选绑定目标窗格 ID）。
    welcome_replay: Option<(Option<u16>, Vec<u8>)>,
    /// 正在重命名的标签 `(tab_id, field)`。
    pub(crate) rename: Option<Box<(u16, TextField)>>,
    /// 查找条状态。
    pub(crate) find: Option<Box<TermFind>>,
    /// 跨标签/跨窗格全局查找浮层状态（`⇧⌘F`）。
    pub(crate) global_find: Option<Box<GlobalFindState>>,
    /// 终端行内 `?` / `？` 无交互 Agent 快捷指令状态、跨窗格草稿与历史（整体装箱仅占 8 B）。
    pub(crate) inline_agent: Box<inline_agent::InlineAgentState>,
    /// 键盘 URL/路径 Hint 模式状态（`⇧⌘U`）。
    pub(crate) link_hints: Option<LinkHintState>,
    /// 跨窗口共享的最近搜索词列表（最新的在前）。
    pub(crate) search_history: Vec<String>,
    /// 下一个终端编号。
    next_id: u16,
    /// 下一个历史行请求编号。
    next_request: u32,
    /// 尚未返回的历史行请求：`req_id -> (tab_id, kind)`。
    requests: HashMap<u32, (u16, ReqKind)>,
    /// 正在等待窗格状态/命令完成的事件驱动 IPC 请求。
    ipc_waiters: Vec<IpcWaiter>,
    /// 窗格语义标签映射表（`pane_id -> tag`，供 Agent 按角色/任务名定位窗格）。
    pub(crate) pane_tags: HashMap<u16, String>,
    /// 各窗格在空闲 Shell 状态下最近一次由 Shell 设置的 OSC 标题，供命令/Agent 退出后恢复。
    pub(crate) pane_shell_titles: HashMap<u16, String>,
    /// 各窗格在命令/Agent 运行期间设置的 OSC 标题，用于在退出回到 Shell 后清理残留标题。
    pub(crate) pane_command_titles: HashMap<u16, String>,
    /// 已锁定的窗格编号集合（锁定后拒绝外部 IPC 写入）。
    pub(crate) locked_panes: HashSet<u16>,
    /// 外部写入高亮记录（`pane_id -> 写入时刻`，用于边框与角标淡出提示）。
    pub(crate) external_writes: HashMap<u16, Instant>,
    /// 终端响铃视觉闪烁记录（`pane_id -> 响铃时刻`，用于短暂边缘闪烁提示）。
    pub(crate) bell_flashes: HashMap<u16, Instant>,
    /// Agent 状态总览面板状态。
    pub(crate) agent_panel: agent_panel::AgentPanelUi,
    /// Tinc 独立 `herdr-core` 后端配置（`config.json` 的 `"tinc"."hc"` 子节）。
    pub(crate) hc_config: hc::HcConfig,
    /// Tinc 独立交互偏好（`config.json` 的 `"tinc"` 节）。
    pub(crate) prefs: settings::TincPrefs,
    /// 当前生效的快捷键查找表（`Arc` 共享，仅占 8 字节内联空间）。
    pub(crate) shortcuts: Arc<shortcuts::ShortcutMap>,
    /// 待确认的普通左键原地单击位置（用于松开时无拖动则移动命令行光标）。
    pending_click_move: Option<Point>,
    /// 当前正在进行矩形（列）选择的窗格编号。
    pub(crate) rect_select: Option<u16>,
    /// 当前窗口四角圆角半径（物理转逻辑前的窗口系统值，全屏时归零），供岛屿卡片做同心圆角。
    pub(crate) corner_radii: [f32; 4],
    /// 当前窗口是否为全局下拉终端（Quick Terminal）。
    pub(crate) is_quick_terminal: bool,
    /// 当前窗口是否为独立单例设置窗口。
    pub(crate) is_settings_window: bool,
    /// 当前环境是否检测到可用的 `hc` 可执行文件。
    pub(crate) hc_available: bool,
    /// 由 `herdr-core` 托管的窗格旁路状态表（按窗格编号索引）。
    hc_panes: HashMap<u16, hc::HcPane>,
    /// 递增的 `hc_panes` 代际号（用于丢弃已关闭/重建窗格的过期异步事件）。
    next_hc_gen: u64,
    /// `hc ls` 菜单异步查询是否正在进行中（防止连点重复派生子进程）。
    hc_live_in_flight: bool,
    /// `hc machine ls` 菜单异步查询是否正在进行中（防止连点重复派生子进程）。
    hc_machines_in_flight: bool,
    /// Agent 面板最近一次因 `Frame` 触发缓存失效的时刻（用于高频输出期间节流）。
    last_agent_panel_frame_inval: Option<Instant>,
    /// Agent 面板因 `Frame` 节流延迟到窗口尾帧补刷的到期时刻。
    agent_panel_inval_due: Option<Instant>,
    /// Agent 面板「一键批准」点击后的短冷却截止时刻（防止在进程状态更新前重复连点）。
    approve_cooldowns: HashMap<u16, Instant>,
    /// 多文件拖入 SSH 窗格时的短时间批次聚合 `(pane_id, paths, flush_at)`。
    pending_ssh_drops: Option<(u16, Vec<PathBuf>, Instant)>,
    /// 后台 `hc` 任务事件发送端。
    hc_tx: mpsc::Sender<hc::HcEvent>,
    /// 后台 `hc` 任务事件接收端。
    hc_rx: mpsc::Receiver<hc::HcEvent>,
    /// 最近一次 `hc ls --json` 缓存的运行中终端列表，供附加菜单点击索引。
    hc_live_cache: Vec<hc::HcLiveItem>,
    /// 最近一次 `hc machine ls --json` 缓存的远程机器列表，供远端新建菜单点击索引。
    hc_machines_cache: Vec<hc::HcMachine>,
    /// 最近一次从本机 `~/.ssh/config` 扫描出的 SSH 主机缓存，供「连接至…」菜单点击索引。
    ssh_hosts_cache: Vec<String>,
    /// Tinc 主动发起的 SSH 窗格会话信息（用于连接复用与文件远端上传）。
    pane_ssh: HashMap<u16, paste::SshSession>,
    /// 后台远端文件上传事件发送端。
    paste_tx: mpsc::Sender<paste::PasteEvent>,
    /// 后台远端文件上传事件接收端。
    paste_rx: mpsc::Receiver<paste::PasteEvent>,
    /// 当前正在进行的 SSH 远端文件上传进度（由右上角 Toast 显示）。
    pub(crate) upload_progress: Option<Box<paste::UploadProgress>>,
    /// 远端上传任务递增序号（用于丢弃旧任务的延迟进度事件）。
    upload_seq: u64,
    /// 启动或运行期错误信息。
    pub error: Option<String>,
    /// 当前右上角 Toast 的显式级别。
    pub(crate) error_level: NoticeLevel,
    /// 非致命错误提示浮条的自动消失时刻。
    error_until: Option<Instant>,
    /// 右上角 Toast 出现时刻（用于与 Winc 一致的滑入淡入动画）。
    pub(crate) error_entered: Option<Instant>,
    /// 正在原地淡出的右上角 Toast `(正文, 可选操作按钮, 开始淡出时刻)`。
    pub(crate) error_leaving: Option<LeavingToast>,
    /// 右上角 Toast 附带的可选操作按钮（按钮文案，目标 URL）。
    pub(crate) error_action: Option<ToastAction>,
    /// 剪贴板句柄。
    clipboard: Option<Clipboard>,
    /// 是否已请求关闭窗口。
    pub should_close: bool,
    /// 唤醒辅助进程消息处理的回调。
    wake: Arc<dyn Fn() + Send + Sync>,
    /// 请求外壳新建窗口的回调。
    open_window: Arc<dyn Fn() + Send + Sync>,
    /// 请求外壳打开或聚焦单例设置窗口的回调。
    open_settings_cb: Arc<dyn Fn(Option<settings::Page>) + Send + Sync>,
    /// 通知外壳配置已变更（广播给其他窗口）。
    notify_config: Arc<dyn Fn() + Send + Sync>,
    /// 通知外壳搜索历史已变更（同步给其他窗口并写回 `state.json`）。
    notify_search_history: Arc<dyn Fn() + Send + Sync>,
    /// 通知外壳汇总所有窗口状态并写回 `state.json`。
    save_state_cb: Arc<dyn Fn() + Send + Sync>,
    /// 通知外壳在主终端窗口触发检查更新。
    check_updates_cb: Arc<dyn Fn() + Send + Sync>,
    /// 通知外壳触发指定版本的应用内下载与安装。
    install_update_cb: Arc<dyn Fn(String, String) + Send + Sync>,
    /// 通知外壳更新状态变更（广播给设置窗口及其他窗口）。
    notify_update_state: Arc<dyn Fn(update::UpdateUiState) + Send + Sync>,
    /// 通知外壳重启已就地更新的应用包并退出当前进程。
    relaunch_cb: Arc<dyn Fn(PathBuf) + Send + Sync>,
    /// 通知外壳命令行入口授权安装/卸载已完成。
    #[cfg(target_os = "macos")]
    notify_shell_command: Arc<dyn Fn(crate::shell_command::Done) + Send + Sync>,
    /// 按当前显示器刷新率缓存的帧间隔（默认 60Hz），避免高频 PTY 期间重复查询 `AppKit`。
    cached_frame_interval: Duration,
    /// 缓存的窗口最小化状态，避免 `about_to_wait` 每轮遍历窗口触发 `AppKit` FFI 查询。
    cached_minimized: bool,
    /// 缓存的窗口完全遮挡状态（`WindowEvent::Occluded`），遮挡时停帧以实现 0 FPS 零后台开销。
    cached_occluded: bool,
    /// 顶栏与侧边栏文本测量/截断的帧间缓存（字号/缩放变化时清空）。
    pub(crate) text_cache: std::cell::RefCell<crate::view::TextLayoutCache>,
    /// 渲染热路径复用的单缓冲文本暂存区（消除逐帧 `format!()` 临时堆分配）。
    pub(crate) scratch_text: std::cell::RefCell<String>,
    /// 绘制 `draw_panes` 时复用的窗格 ID 临时缓冲。
    pub(crate) scratch_pane_ids: Vec<u16>,
    /// 绘制 `draw_header_tabs` 时复用的标签宽度临时缓冲。
    pub(crate) scratch_tab_names: Vec<f32>,
    /// 绘制 `draw_pane` 时复用的行内选区/查找标记临时缓冲。
    pub(crate) scratch_marks: Vec<(usize, usize, cpui_render::Color)>,
    /// 上一次执行 `redraw` 的时刻（用于按显示器刷新率合并连续 PTY 输出帧）。
    last_draw: Option<Instant>,
    /// 延迟到下一个刷新周期触发的 PTY 重绘时刻（无 `DisplayLink` 时的退回路径）。
    pty_redraw_at: Option<Instant>,
    /// 按需启用的渲染性能采样器（`TINC_PERF`）。
    perf: Option<Box<perf::PerfStats>>,
    /// macOS 14+ 显示器刷新同步链接（VSync 60–120Hz，用于合并高频 PTY 输出与平滑 UI 动画）。
    #[cfg(target_os = "macos")]
    display_link: Option<crate::macos::DisplayLink>,
    /// 显示链接当前是否处于运行状态（空闲时自动暂停，零后台开销）。
    #[cfg(target_os = "macos")]
    display_link_running: bool,
    /// 首次按需创建 `DisplayLink` 失败后标记为不可用，避免后续重复尝试创建。
    #[cfg(target_os = "macos")]
    display_link_unavailable: bool,
    /// 是否有尚未在下一 `VSync` 帧绘制的 PTY 输出变更。
    pty_pending_redraw: bool,
    /// 后台检查更新结果接收端。
    update_check_rx: Option<mpsc::Receiver<update::UpdateCheckResult>>,
    /// 后台更新下载与安装结果接收端。
    update_download_rx: Option<mpsc::Receiver<update::UpdateDownloadMessage>>,
    /// macOS 窗口红绿灯管理器（复用 `winc-app/src/macos/window.rs`，含全屏过渡恢复）。
    #[cfg(target_os = "macos")]
    pub(crate) traffic_lights: Option<crate::macos::TrafficLights>,
    /// 本窗口最近已处理的后台链接探测代数（避免多窗口共用全局 Bool 互相吞掉刷新信号）。
    last_link_probe_gen: u64,
    #[cfg(target_os = "macos")]
    published_selection: Option<PublishedSelection>,
}

/// 独立设置窗口在指定缩放倍数下的最小尺寸（逻辑像素，对齐 Winc `647ecbb58`）。
pub(crate) fn settings_window_min(zoom: f32) -> (f64, f64) {
    let zoom = f64::from(zoom);
    ((660.0 * zoom).round(), (480.0 * zoom).round())
}

/// 已公开给 macOS 辅助功能接口的选区标识（与 Winc `selected::Picked` 一致）。
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PublishedSelection {
    Nothing,
    Terminal { id: u16, from: Point, to: Point },
    Field { focus: Focus, len: usize, start: usize, end: usize },
}

impl TincApp {
    /// 创建一个新的 Tinc 窗口状态。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        window_key: u32,
        config: Config,
        themes: Arc<Themes>,
        font_system: FontSystem,
        wake: Arc<dyn Fn() + Send + Sync>,
        open_window: Arc<dyn Fn() + Send + Sync>,
        open_settings_cb: Arc<dyn Fn(Option<settings::Page>) + Send + Sync>,
        notify_config: Arc<dyn Fn() + Send + Sync>,
        notify_search_history: Arc<dyn Fn() + Send + Sync>,
        save_state_cb: Arc<dyn Fn() + Send + Sync>,
        check_updates_cb: Arc<dyn Fn() + Send + Sync>,
        install_update_cb: Arc<dyn Fn(String, String) + Send + Sync>,
        notify_update_state: Arc<dyn Fn(update::UpdateUiState) + Send + Sync>,
        relaunch_cb: Arc<dyn Fn(PathBuf) + Send + Sync>,
        #[cfg(target_os = "macos")] notify_shell_command: Arc<
            dyn Fn(crate::shell_command::Done) + Send + Sync,
        >,
        restore_state: Option<state::SavedWindow>,
        search_history: Vec<String>,
        shells: Vec<ShellChoice>,
        prefs: settings::TincPrefs,
        hc_config: hc::HcConfig,
        hc_available: bool,
        is_settings_window: bool,
        prewarmed_client: Option<helper::PtyTransport>,
    ) -> Self {
        let mut fonts = ViewFonts::of(&config);
        apply_terminal_line_height(&mut fonts, prefs.terminal_line_height);
        let metrics = TextMetrics::placeholder(&fonts);
        #[cfg(target_os = "macos")]
        let system_dark = crate::macos::system_is_dark();
        #[cfg(not(target_os = "macos"))]
        let system_dark = true;
        let dark = match config.theme.unwrap_or(ThemeChoice::Auto) {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::Auto => system_dark,
        };
        let palette = palette_for(&config, &themes, dark);
        let terminal_palette = terminal_palette_for(&config, &themes, dark);
        let window_frame = restore_state.as_ref().and_then(|s| s.window);
        let has_restore = config.terminal_restore_session != Some(false)
            && restore_state.as_ref().is_some_and(|s| !s.tabs.is_empty());
        let pending_spawns = if has_restore || is_settings_window {
            Vec::new()
        } else {
            vec![PendingSpawn {
                id: None,
                cwd: Vec::new(),
                split_into: None,
                shell: None,
                tag: None,
                env: Vec::new(),
                ssh_session: None,
            }]
        };
        let saved_config = config.clone();
        let mut agent_panel = agent_panel::AgentPanelUi::default();
        if has_restore
            && let Some(saved) = restore_state.as_ref()
        {
            agent_panel.restore_layout(saved.agent_sidebar_open, saved.agent_sidebar_width);
        }
        let restore_state = has_restore.then_some(restore_state).flatten();
        let (hc_tx, hc_rx) = mpsc::channel();
        let (paste_tx, paste_rx) = mpsc::channel();
        Self {
            window_key,
            renderer: None,
            window: None,
            confirm: None,
            font_system,
            config: Box::new(config),
            saved_config: Box::new(saved_config),
            themes,
            system_dark,
            palette,
            terminal_palette,
            fonts,
            metrics,
            dirty: false,
            focused: true,
            window_size: (1024.0, 768.0),
            window_frame,
            frame_due: None,
            state_save_due: None,
            config_save_due: None,
            prefs_save_due: None,
            mouse: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            option_side: (false, false),
            shells,
            focus: Focus::Terminal,
            blink: Blink { visible: true },
            blink_at: Instant::now() + BLINK,
            auto_scroll_at: None,
            preedit: String::new(),
            ime: ImeState::default(),
            preedit_cursor: None,
            ime_cursor: None,
            last_ime_cursor: None,
            ime_allowed: None,
            dsh_seen_tool_blocks: std::collections::HashSet::new(),
            settings: Box::new(settings::SettingsUi::default()),
            header_hits: Vec::new(),
            hover: None,
            tooltip: TooltipState::default(),
            hover_split: None,
            hover_pane: None,
            toolbar_entered: None,
            toolbar_leaving: None,
            hover_band: None,
            hover_sticky: false,
            hover_link: None,
            hover_link_key: None,
            drag: Drag::None,
            tab_scroll: 0.0,
            tab_max_scroll: 0.0,
            tab_area: Rect::new(0.0, 0.0, 0.0, 0.0),
            tab_rects: Vec::new(),
            last_mouse_cell: None,
            last_click: None,
            title_click: None,
            deferred_header_hit: None,
            deferred_confirm_hit: None,
            wheel_zoom_acc: 0.0,
            wheel_zooming: false,
            pinch_acc: 0.0,
            client: prewarmed_client,
            daemon_pool: Box::default(),
            ready: false,
            crashed: false,
            tabs: Vec::new(),
            split_layouts: Vec::new(),
            closed_tabs: Vec::new(),
            active: 0,
            pending_spawns,
            deferred_tab_spawns: std::collections::VecDeque::new(),
            deferred_tab_spawn_at: None,
            restore_state: restore_state.map(Box::new),
            welcome_replay: None,
            rename: None,
            find: None,
            global_find: None,
            inline_agent: Box::default(),
            link_hints: None,
            search_history,
            next_id: 0,
            next_request: 0,
            requests: HashMap::new(),
            ipc_waiters: Vec::new(),
            pane_tags: HashMap::new(),
            pane_shell_titles: HashMap::new(),
            pane_command_titles: HashMap::new(),
            locked_panes: HashSet::new(),
            external_writes: HashMap::new(),
            bell_flashes: HashMap::new(),
            agent_panel,
            hc_config,
            shortcuts: Arc::new(shortcuts::ShortcutMap::from_prefs(&prefs)),
            prefs,
            pending_click_move: None,
            rect_select: None,
            corner_radii: [0.0; 4],
            is_quick_terminal: false,
            is_settings_window,
            hc_available,
            installed_agents_mask: 0,
            hc_panes: HashMap::new(),
            next_hc_gen: 1,
            hc_live_in_flight: false,
            hc_machines_in_flight: false,
            last_agent_panel_frame_inval: None,
            agent_panel_inval_due: None,
            approve_cooldowns: HashMap::new(),
            pending_ssh_drops: None,
            hc_tx,
            hc_rx,
            hc_live_cache: Vec::new(),
            hc_machines_cache: Vec::new(),
            ssh_hosts_cache: Vec::new(),
            pane_ssh: HashMap::new(),
            paste_tx,
            paste_rx,
            upload_progress: None,
            upload_seq: 0,
            error: None,
            error_level: NoticeLevel::Error,
            error_until: None,
            error_entered: None,
            error_leaving: None,
            error_action: None,
            clipboard: None,
            should_close: false,
            wake,
            open_window,
            open_settings_cb,
            notify_config,
            notify_search_history,
            save_state_cb,
            check_updates_cb,
            install_update_cb,
            notify_update_state,
            relaunch_cb,
            #[cfg(target_os = "macos")]
            notify_shell_command,
            cached_frame_interval: Duration::from_micros(16_667),
            cached_minimized: false,
            cached_occluded: false,
            text_cache: std::cell::RefCell::new(crate::view::TextLayoutCache::default()),
            scratch_text: std::cell::RefCell::new(String::with_capacity(64)),
            scratch_pane_ids: Vec::new(),
            scratch_tab_names: Vec::new(),
            scratch_marks: Vec::new(),
            last_draw: None,
            pty_redraw_at: None,
            perf: perf::PerfStats::from_env(window_key).map(Box::new),
            #[cfg(target_os = "macos")]
            display_link: None,
            #[cfg(target_os = "macos")]
            display_link_running: false,
            #[cfg(target_os = "macos")]
            display_link_unavailable: false,
            pty_pending_redraw: false,
            update_check_rx: None,
            update_download_rx: None,
            last_link_probe_gen: 0,
            #[cfg(target_os = "macos")]
            traffic_lights: None,
            #[cfg(target_os = "macos")]
            published_selection: None,
        }
    }

    /// 同步最新应用更新状态到本窗口的设置界面并按需触发重绘。
    pub(crate) fn adopt_update_state(&mut self, state: update::UpdateUiState) {
        if self.settings.update_state != state {
            self.settings.update_state = state;
            if self.settings.open || self.is_settings_window {
                self.request_redraw();
            }
        }
    }

    /// 绑定系统窗口并初始化渲染器与 `tinc-pty`；`show_background` 为真时以不抢焦方式显示（供多窗口错峰恢复）。
    pub fn attach_window(&mut self, window: Arc<Window>, show_background: bool) {
        if show_background {
            self.focused = false;
        }
        if self.is_quick_terminal {
            self.agent_panel.open = false;
        }
        if let Some(theme) = window.theme() {
            self.apply_system_theme(theme);
        }
        let base_bg = if self.is_settings_window {
            self.palette.editor_bg
        } else {
            self.palette.frame_bg
        };
        match Renderer::with_font_system(
            window.clone(),
            base_bg,
            self.font_system.clone(),
        ) {
            Ok(mut renderer) => {
                let zoom = f32::from(self.config.ui_zoom.unwrap_or(100)) / 100.0;
                renderer.set_zoom(zoom);
                self.window_size = renderer.logical_size();
                self.renderer = Some(Box::new(renderer));
                self.measure_fonts();
            }
            Err(err) => {
                self.error = Some(crate::i18n::tr_fmt!("渲染器初始化失败：{err}", "轉譯器初始化失敗：{err}", "Failed to initialize renderer: {err}"));
                self.error_level = NoticeLevel::Error;
            }
        }
        self.window = Some(window.clone());
        self.apply_window_appearance();
        #[cfg(target_os = "macos")]
        {
            let lights_win = Arc::clone(&window);
            self.traffic_lights = crate::macos::TrafficLights::new(
                &window,
                f64::from(HEADER_HEIGHT),
                f64::from(crate::theme::TRAFFIC_LIGHT_LEFT),
                move || lights_win.request_redraw(),
            );
        }
        self.place_traffic_lights();
        self.sync_window_corners();
        self.refresh_frame_interval();
        self.refresh_minimized();
        self.note_window_frame();
        if !self.is_settings_window {
            if self.has_any_transport() {
                self.broadcast_theme();
            } else {
                self.start_helper();
            }
            if self.has_any_transport() {
                self.poll_terminal();
            }
        }
        // 先在窗口显示前绘制首帧再显示，避免最大化启动或首帧丢失导致白屏/全空（对齐 Winc）。
        self.redraw();
        if !self.is_quick_terminal {
            #[cfg(target_os = "macos")]
            if show_background {
                crate::macos::show_window_background(&window);
            } else {
                window.set_visible(true);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = show_background;
                window.set_visible(true);
            }
        }
    }

    /// 按需懒初始化系统剪贴板句柄，避免在冷启动首帧前触碰剪贴板服务。
    pub(super) fn clipboard_mut(&mut self) -> Option<&mut Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    /// 同步系统窗口四角圆角半径（全屏时为 `0`），供岛屿卡片计算同心圆角。
    pub(crate) fn sync_window_corners(&mut self) {
        self.corner_radii = match &self.window {
            Some(window) if window.fullscreen().is_some() => [0.0; 4],
            #[cfg(target_os = "macos")]
            Some(window) => crate::macos::window_corner_radii(window),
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
            self.frame_due = Some(Instant::now() + FRAME_SETTLE);
        }
    }

    /// 窗口位置变化处理。
    pub fn on_moved(&mut self) {
        self.title_click = None;
        self.refresh_frame_interval();
        self.refresh_minimized();
        self.window_frame_changed();
    }

    /// 记录窗口当前实际逻辑大小和位置（对齐 Winc `note_window_frame`，不受 `ui_zoom` 影响）。
    fn note_window_frame(&mut self) {
        let Some(window) = &self.window else {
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
        self.window_frame = Some(WindowFrame {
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
        if self.frame_due.take().is_some() || self.window_frame.is_none() {
            self.note_window_frame();
        }
        let window = self.window.as_ref()?;
        let maximized = window.is_maximized();
        let frame = match self.window_frame {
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
                Focus::Terminal => self.preedit.as_str(),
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
        let (_, end) = self.preedit_cursor?;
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
            self.preedit.clear();
            self.preedit_cursor = None;
            self.ime.field_preedit.clear();
        }
        self.settle_focus();
    }

    /// 核对焦点与输入框的一致性：焦点移走时收尾标签改名框与快捷键录制态，输入框已关闭时把焦点交还终端。
    pub(crate) fn settle_focus(&mut self) {
        if self.rename.is_some() && self.focus != Focus::Rename {
            self.finish_rename(true);
        }
        if self.settings.recorder.is_some() && self.focus != Focus::ShortcutRecord {
            self.cancel_shortcut_recording();
        }
        if let Some(pane_id) = self.inline_agent.active.as_ref().map(|p| p.pane_id) {
            if self.pane_by_id(pane_id).is_none() {
                self.inline_agent.active = None;
            } else if self.tabs.get(self.active).is_none_or(|t| t.id != pane_id) {
                self.stash_inline_agent_for_switch();
            }
        }
        let stale = match self.focus {
            Focus::Terminal => false,
            Focus::Rename => self.rename.is_none(),
            Focus::Find => self.find.is_none(),
            Focus::GlobalFind => self.global_find.is_none(),
            Focus::SettingsSearch | Focus::SettingsHcPath | Focus::SettingsAgentArgs => {
                !self.settings.open
            }
            Focus::ShortcutRecord => !self.settings.open || self.settings.recorder.is_none(),
            Focus::AgentPanel => !self.agent_panel.open,
            Focus::InlineAgent => self.inline_agent.active.is_none(),
        };
        if stale {
            self.focus = Focus::Terminal;
            self.preedit.clear();
            self.preedit_cursor = None;
            self.ime.field_preedit.clear();
        }
    }

    /// 重置光标闪烁周期，使光标立即可见。
    fn reset_blink(&mut self) {
        self.blink.visible = true;
        self.blink_at = Instant::now() + BLINK;
    }

    /// 跟随系统深浅色切换主题。
    pub fn apply_system_theme(&mut self, theme: Theme) {
        self.system_dark = theme == Theme::Dark;
        self.refresh_palette_with(false);
    }

    fn refresh_palette(&mut self) {
        self.refresh_palette_with(true);
    }

    fn refresh_palette_with(&mut self, query_system: bool) {
        let choice = self.config.theme.unwrap_or(ThemeChoice::Auto);
        #[cfg(target_os = "macos")]
        if query_system && choice == ThemeChoice::Auto {
            self.system_dark = crate::macos::system_is_dark();
        }
        let _ = query_system;
        let dark = match choice {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::Auto => self.system_dark,
        };
        let next = palette_for(&self.config, &self.themes, dark);
        let next_terminal = terminal_palette_for(&self.config, &self.themes, dark);
        let mut redraw = false;
        if self.palette != next {
            self.palette = next;
            self.settings.invalidate_backdrop();
            if let Some(renderer) = &mut self.renderer {
                renderer.set_background(if self.is_settings_window {
                    self.palette.editor_bg
                } else {
                    self.palette.frame_bg
                });
            }
            redraw = true;
        }
        if self.terminal_palette != next_terminal {
            self.terminal_palette = next_terminal;
            self.broadcast_theme();
            redraw = true;
        }
        if redraw {
            self.request_redraw();
        }
        // 即使色板碰巧未变（如系统本身为深色时从固定「深色」切回「跟随系统」），也要同步释放或锁定窗口外观。
        self.apply_window_appearance();
        self.place_traffic_lights();
    }

    /// 按当前配置重新加载字体系统（有渲染器时就地更新，共用字体的窗口同步生效）。
    fn apply_fonts(&mut self) -> Result<(), String> {
        let fonts = build_font_set(&self.config);
        let err_msg = |err| {
            crate::i18n::tr_fmt!("加载字体失败：{err}", "載入字體失敗：{err}", "Failed to load fonts: {err}")
        };
        match &mut self.renderer {
            Some(renderer) => renderer.set_fonts(&fonts).map_err(err_msg)?,
            None => {
                self.font_system = FontSystem::new(&fonts).map_err(err_msg)?;
            }
        }
        Ok(())
    }

    /// 当前界面缩放倍数（`ui_zoom` 百分比换算，默认 `1.0`）。
    pub(crate) fn ui_zoom_factor(&self) -> f32 {
        f32::from(self.config.ui_zoom.unwrap_or(100)) / 100.0
    }

    /// 当前焦点是否接受输入法输入（无弹窗且处于活跃终端或单行输入框）。
    pub(super) fn takes_ime(&self) -> bool {
        if self.confirm.is_some() {
            return false;
        }
        if self.settings.open {
            return matches!(
                self.focus,
                Focus::SettingsSearch | Focus::SettingsHcPath | Focus::SettingsAgentArgs
            );
        }
        match self.focus {
            Focus::Find => self.find.is_some(),
            Focus::GlobalFind => self.global_find.is_some(),
            Focus::Rename => self.rename.is_some(),
            Focus::InlineAgent => self.inline_agent.active.is_some(),
            Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs
            | Focus::ShortcutRecord
            | Focus::AgentPanel => false,
            Focus::Terminal => self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.ended.is_none() && !self.crashed),
        }
    }

    /// 返回当前持有焦点的单行输入框可变引用（查找、标签重命名、设置搜索）。
    pub(super) fn focused_field_mut(&mut self) -> Option<&mut TextField> {
        match self.focus {
            Focus::Find => self.find.as_mut().map(|f| &mut f.field),
            Focus::GlobalFind => self.global_find.as_mut().map(|g| &mut g.field),
            Focus::Rename => self.rename.as_deref_mut().map(|(_, f)| f),
            Focus::InlineAgent => self.inline_agent.active.as_mut().map(|p| &mut p.field),
            Focus::SettingsSearch => self.settings.open.then_some(&mut self.settings.search),
            Focus::SettingsHcPath => self.settings.open.then_some(&mut self.settings.hc_path),
            Focus::SettingsAgentArgs => {
                self.settings.open.then_some(&mut self.settings.agent_extra_args)
            }
            Focus::Terminal | Focus::ShortcutRecord | Focus::AgentPanel => None,
        }
    }

    /// 采用新配置（本窗口修改或从其他窗口同步）。
    pub fn adopt_config(&mut self, config: Config) {
        let fonts_changed = self.config.ui_font != config.ui_font
            || self.config.ui_font_weight != config.ui_font_weight
            || self.config.terminal_font != config.terminal_font
            || self.config.terminal_font_weight != config.terminal_font_weight
            || self.config.editor_font != config.editor_font
            || self.config.editor_font_weight != config.editor_font_weight
            || self.config.language != config.language;
        let zoom_changed = self.config.ui_zoom != config.ui_zoom;
        let turned_off_restore_output = self.config.terminal_restore_output != Some(false)
            && config.terminal_restore_output == Some(false);
        crate::i18n::apply_choice(config.language);
        *self.config = config;
        if zoom_changed {
            self.last_ime_cursor = None;
        }
        if turned_off_restore_output {
            self.stop_terminal_outputs();
        }
        if fonts_changed {
            let _ = self.apply_fonts();
        }
        self.fonts = ViewFonts::of(&self.config);
        apply_terminal_line_height(&mut self.fonts, self.prefs.terminal_line_height);
        let zoom = self.ui_zoom_factor();
        if let Some(renderer) = &mut self.renderer {
            renderer.set_zoom(zoom);
            self.window_size = renderer.logical_size();
        }
        if self.is_settings_window
            && let Some(window) = &self.window
        {
            let (min_w, min_h) = settings_window_min(zoom);
            window.set_min_inner_size(Some(winit::dpi::LogicalSize::new(min_w, min_h)));
        }
        self.settings.invalidate_backdrop();
        self.measure_fonts();
        self.place_traffic_lights();
        self.refresh_palette();
        self.sync_terminal_sizes();
        self.request_redraw();
    }

    /// 当前窗口是否启用逐像素背景透明合成（macOS 终端窗不透明度 `< 100%`，或设置窗启用「外框 / 整窗」毛玻璃）。
    pub(crate) fn per_pixel_transparent(&self) -> bool {
        cfg!(target_os = "macos")
            && self.prefs.window_alpha() < 0.999
            && (!self.is_settings_window
                || self.prefs.window_vibrancy != settings::WindowVibrancyMode::Off)
    }

    /// 当前窗口的终端窗格（或设置窗右侧内容区）是否也透出背景（整窗毛玻璃或终端窗关闭毛玻璃且不透明度 `< 100%`）。
    pub(crate) fn translucent_panes(&self) -> bool {
        self.per_pixel_transparent()
            && self.prefs.window_vibrancy != settings::WindowVibrancyMode::Chrome
    }

    /// 返回窗口外框底色：逐像素透明模式下按不透明度带 alpha，其余模式保持不透明 `frame_bg`。
    pub(crate) fn chrome_frame_bg(&self) -> Color {
        if self.per_pixel_transparent() {
            self.palette.frame_bg.alpha(self.prefs.window_alpha())
        } else {
            self.palette.frame_bg
        }
    }

    /// 返回终端窗格/设置右侧底色：外框模式或 100% 不透明度下保持实色，整窗/关闭毛玻璃且 `< 100%` 时带 alpha。
    pub(crate) fn pane_surface_bg(&self, editor_bg: Color) -> Color {
        if self.translucent_panes() {
            editor_bg.alpha(self.prefs.window_alpha())
        } else {
            editor_bg
        }
    }

    /// 应用当前窗口的透明度、外观模式与 macOS 毛玻璃效果。
    pub(crate) fn apply_window_appearance(&mut self) {
        let transparent = self.per_pixel_transparent();
        if let Some(renderer) = &mut self.renderer {
            renderer.set_transparent(transparent);
        }
        #[cfg(target_os = "macos")]
        if let Some(window) = &self.window {
            let follow_system = self.config.theme.unwrap_or(ThemeChoice::Auto) == ThemeChoice::Auto;
            let (opacity, vibrancy) = if self.is_settings_window && !transparent {
                (100, settings::WindowVibrancyMode::Off)
            } else {
                (self.prefs.window_opacity, self.prefs.window_vibrancy)
            };
            crate::macos::apply_window_appearance(
                window,
                opacity,
                vibrancy,
                follow_system,
                self.palette.dark,
            );
        }
    }

    /// 采用外壳广播的共享快捷键表（多窗口零拷贝共享 `Arc<ShortcutMap>`）。
    pub(crate) fn adopt_shortcuts(&mut self, shortcuts: Arc<shortcuts::ShortcutMap>) {
        self.shortcuts = shortcuts;
        self.request_redraw();
    }

    /// 采用同步过来的 Tinc 独立偏好并刷新窗口外观与快捷键表。
    pub(crate) fn adopt_prefs(&mut self, prefs: settings::TincPrefs) {
        let height_changed = self.prefs.quick_terminal_height != prefs.quick_terminal_height
            || self.prefs.quick_terminal_position != prefs.quick_terminal_position
            || self.prefs.quick_terminal_width != prefs.quick_terminal_width;
        let line_height_changed = self.prefs.terminal_line_height != prefs.terminal_line_height;
        let padding_changed = self.prefs.terminal_padding != prefs.terminal_padding;
        let shortcuts_changed = self.prefs.shortcuts != prefs.shortcuts
            || self.prefs.quick_terminal_hotkey != prefs.quick_terminal_hotkey;
        let preview_prefs_changed = self.prefs.default_agent != prefs.default_agent
            || self.prefs.inline_agent_permission != prefs.inline_agent_permission
            || self.prefs.inline_agent_extra_args != prefs.inline_agent_extra_args;
        self.prefs = prefs;
        if preview_prefs_changed {
            self.settings.command_preview_copied = false;
        }
        if self.focus != Focus::SettingsAgentArgs {
            self.settings
                .agent_extra_args
                .set_text(&self.prefs.inline_agent_extra_args);
        }
        if shortcuts_changed {
            self.shortcuts = Arc::new(shortcuts::ShortcutMap::from_prefs(&self.prefs));
        }
        if line_height_changed {
            self.fonts = ViewFonts::of(&self.config);
            apply_terminal_line_height(&mut self.fonts, self.prefs.terminal_line_height);
            self.measure_fonts();
        }
        if line_height_changed || padding_changed {
            self.sync_terminal_sizes();
        }
        #[cfg(target_os = "macos")]
        if height_changed
            && self.is_quick_terminal
            && let Some(window) = &self.window
            && crate::macos::is_window_visible(window)
        {
            crate::macos::resize_quick_window_in_place(
                window,
                self.prefs.quick_terminal_position,
                self.prefs.quick_terminal_width,
                self.prefs.quick_terminal_height,
                self.prefs.quick_terminal_animate,
            );
        }
        let _ = height_changed;
        self.settings.invalidate_backdrop();
        self.apply_window_appearance();
        self.place_traffic_lights();
        self.request_redraw();
    }

    /// 根据当前偏好中的行高与内边距缩放刷新字体行高和终端网格尺寸。
    pub(crate) fn refresh_terminal_layout_metrics(&mut self) {
        self.fonts = ViewFonts::of(&self.config);
        apply_terminal_line_height(&mut self.fonts, self.prefs.terminal_line_height);
        self.measure_fonts();
        self.sync_terminal_sizes();
    }

    /// 采用同步过来的 `herdr-core` 后端配置。
    pub(crate) fn adopt_hc_config(&mut self, hc_config: hc::HcConfig) {
        self.hc_config = hc_config;
        self.release_idle_daemon_transports();
        if self.focus != Focus::SettingsHcPath {
            self.settings
                .hc_path
                .set_text(self.hc_config.hc_path.as_deref().unwrap_or(""));
        }
        self.hc_available = hc::is_available(&self.hc_config);
        self.request_redraw();
    }

    /// 提交设置页「hc 路径」输入框内容并持久化到 `config.json`（空串恢复为自动检测）。
    pub(super) fn commit_hc_path(&mut self) {
        let trimmed = self.settings.hc_path.text().trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.settings
            .hc_path
            .set_text(next.as_deref().unwrap_or(""));
        if self.hc_config.hc_path != next {
            self.hc_config.hc_path = next;
            self.hc_config.save();
            self.spawn_settings_probe(true, true);
            (self.notify_config)();
            self.request_redraw();
        }
    }

    /// 取消设置页「hc 路径」编辑并还原为当前已保存的路径。
    pub(super) fn cancel_hc_path_edit(&mut self) {
        self.settings
            .hc_path
            .set_text(self.hc_config.hc_path.as_deref().unwrap_or(""));
    }

    /// 采用外壳后台预热探测到的本机已安装 AI Agent 列表。
    pub(crate) fn adopt_installed_agents(
        &mut self,
        agents: Vec<(crate::agent::AgentKind, crate::agent::AgentStatus)>,
    ) {
        self.installed_agents_mask = crate::agent::installed_agents_mask(&agents);
        self.settings.installed_agents = agents;
        if let Some(prompt) = self.inline_agent.active.as_mut()
            && prompt.target_agent.is_none()
        {
            prompt.target_agent = inline_agent::resolve_initial_target_agent(
                self.prefs.default_agent,
                self.installed_agents_mask,
            );
            self.request_redraw();
        }
        if self.is_settings_window || self.settings.open {
            self.request_redraw();
        }
    }

    /// 统一应用 Tinc 独立偏好变更：重置命令预览复制态、防抖保存、按需刷新布局外观并跨窗口广播。
    pub(super) fn apply_prefs_change(&mut self, refresh_appearance: bool) {
        self.settings.command_preview_copied = false;
        self.schedule_prefs_save();
        if refresh_appearance {
            self.settings.invalidate_backdrop();
            self.refresh_terminal_layout_metrics();
            self.apply_window_appearance();
            self.place_traffic_lights();
        }
        (self.notify_config)();
        self.request_redraw();
    }

    /// 提交当前持有焦点的设置页单行输入框（`hc 路径` 或 `附加 CLI 参数`）。
    pub(super) fn commit_active_settings_field(&mut self) {
        if self.focus == Focus::SettingsHcPath {
            self.commit_hc_path();
        } else if self.focus == Focus::SettingsAgentArgs {
            self.commit_agent_extra_args();
        }
    }

    /// 提交设置页「附加 CLI 参数」输入框内容并防抖持久化到 `config.json`。
    pub(super) fn commit_agent_extra_args(&mut self) {
        let next = self.settings.agent_extra_args.text().trim().to_owned();
        self.settings.agent_extra_args.set_text(&next);
        if self.prefs.inline_agent_extra_args != next {
            self.prefs.inline_agent_extra_args = next;
            self.apply_prefs_change(false);
        }
    }

    /// 取消设置页「附加 CLI 参数」编辑并还原为当前已保存的值。
    pub(super) fn cancel_agent_extra_args_edit(&mut self) {
        if self.settings.agent_extra_args.text() != self.prefs.inline_agent_extra_args {
            self.settings.command_preview_copied = false;
        }
        self.settings
            .agent_extra_args
            .set_text(&self.prefs.inline_agent_extra_args);
    }

    /// 应用本窗口的配置变更并广播给其他窗口，同时防抖写回 Tinc 独立的 `config.json`。
    fn save_config(&mut self) {
        let cfg = (*self.config).clone();
        self.adopt_config(cfg);
        self.config_save_due = Some(Instant::now() + CONFIG_SAVE_DELAY);
        (self.notify_config)();
    }

    /// 标记 Tinc 独立偏好已变更，延迟防抖写回 `config.json`。
    pub(super) fn schedule_prefs_save(&mut self) {
        self.prefs_save_due = Some(Instant::now() + CONFIG_SAVE_DELAY);
    }

    /// 立即将挂起的防抖配置与 Tinc 偏好写回 `config.json`，并排空异步写盘队列。
    pub(crate) fn flush_pending_config_saves(&mut self) {
        self.commit_active_settings_field();
        crate::paths::flush_async_writes();
        if self.config_save_due.take().is_some()
            && let Some(path) = crate::paths::config_path()
            && let Ok(saved) = self.config.save_to(&path, &self.saved_config)
        {
            *self.saved_config = saved.config;
        }
        if self.prefs_save_due.take().is_some()
            && let Some(path) = crate::paths::config_path()
        {
            let _ = self.prefs.save_to_config(&path);
        }
    }

    /// 打开全局配置文件（`config.json`）；文件尚未创建时先写入当前配置再交由系统默认编辑器打开。
    pub(super) fn open_config_file(&mut self) {
        self.flush_pending_config_saves();
        let Some(path) = crate::paths::config_path() else {
            return;
        };
        if !path.exists() {
            if let Ok(saved) = self.config.save_to(&path, &self.saved_config) {
                *self.saved_config = saved.config;
            }
            if !path.exists() {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = crate::paths::write_atomic(&path, "{}\n", false);
            }
        }
        links::open_paths_with_system(&[path]);
    }

    /// 设置新版本首次启动时待写入活动终端窗格的帮助输出。
    pub(crate) fn set_welcome_help_replay(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.welcome_replay = Some((None, bytes));
        }
    }

    /// 取出待写入指定窗格的新版本欢迎帮助输出（若绑定了其他窗格则保留不消费）。
    pub(super) fn take_welcome_replay_for(&mut self, pane_id: u16) -> Vec<u8> {
        let matches = self
            .welcome_replay
            .as_ref()
            .is_some_and(|(target, _)| target.is_none_or(|id| id == pane_id));
        if matches {
            self.welcome_replay
                .take()
                .map_or_else(Vec::new, |(_, bytes)| bytes)
        } else {
            Vec::new()
        }
    }

    /// 按当前字号与渲染缩放比例重新测量字体度量；字号、字体或缩放比例变化后调用。
    fn measure_fonts(&mut self) {
        let scale = self.renderer.as_ref().map_or(1.0, |renderer| renderer.scale());
        self.metrics = TextMetrics::of(&self.font_system, &self.fonts, scale);
        self.text_cache.borrow_mut().clear();
    }

    /// 窗口尺寸变化处理。
    pub fn on_resized(&mut self) {
        self.refresh_minimized();
        if self.is_minimized() {
            self.set_display_link_running(false);
        }
        self.refresh_frame_interval();
        self.window_frame_changed();
        self.place_traffic_lights();
        let rescaled = self.renderer.as_mut().is_some_and(|renderer| {
            let before = renderer.scale();
            renderer.resize();
            self.window_size = renderer.logical_size();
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
        self.focused = focused;
        self.refresh_minimized();
        self.settings.invalidate_backdrop();
        if !focused {
            self.cancel_shortcut_recording();
            self.ime.field_preedit.clear();
            self.option_side = (false, false);
            self.modifiers = ModifiersState::empty();
            self.drag = Drag::None;
            self.auto_scroll_at = None;
            self.deferred_header_hit = None;
            self.deferred_confirm_hit = None;
            self.wheel_zoom_acc = 0.0;
            self.wheel_zooming = false;
            self.pinch_acc = 0.0;
            self.dismiss_tooltip();
            self.clear_main_hover();
            self.dismiss_popover(false);
            self.agent_panel.hover = None;
            self.hover_link_key = None;
            self.update_cursor_icon();
            #[cfg(target_os = "macos")]
            self.withdraw_selection();
        }
        self.reset_blink();
        if focused {
            self.inline_agent.last_window_focus_at = Some(Instant::now());
            if let Some(pane_id) = self.tabs.get(self.active).map(|t| t.id) {
                self.mark_pane_seen(pane_id);
            }
            if matches!(self.focus, Focus::Terminal | Focus::InlineAgent) {
                self.restore_inline_agent_for_active_pane();
            }
            self.mark_state_dirty();
        } else {
            self.inline_agent.last_window_focus_at = None;
        }
        if let Some(tab) = self.tabs.get(self.active) {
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
        if !self.focused {
            return;
        }
        let picked = self.picked_selection();
        if self.published_selection == Some(picked) {
            return;
        }
        self.published_selection = Some(picked);
        let selected = self.selected_for_accessibility(picked).map(|(range, text)| {
            let getter: crate::macos::SelectedText = Box::new(move || text.clone());
            (range, getter)
        });
        if let Some(window) = &self.window {
            crate::macos::publish_selection(window, selected);
        }
    }

    /// 窗口失去焦点时撤下已公开的辅助功能选区。
    #[cfg(target_os = "macos")]
    fn withdraw_selection(&mut self) {
        if self.published_selection.take().is_some()
            && let Some(window) = &self.window
        {
            crate::macos::publish_selection(window, None);
        }
    }

    #[cfg(target_os = "macos")]
    fn active_text_field(&self) -> Option<&TextField> {
        match self.focus {
            Focus::Find => self.find.as_ref().map(|f| &f.field),
            Focus::GlobalFind => self.global_find.as_ref().map(|g| &g.field),
            Focus::Rename => self.rename.as_deref().map(|(_, f)| f),
            Focus::InlineAgent => self.inline_agent.active.as_ref().map(|p| &p.field),
            Focus::SettingsSearch => self.settings.open.then_some(&self.settings.search),
            Focus::SettingsHcPath => self.settings.open.then_some(&self.settings.hc_path),
            Focus::SettingsAgentArgs => {
                self.settings.open.then_some(&self.settings.agent_extra_args)
            }
            Focus::Terminal | Focus::ShortcutRecord | Focus::AgentPanel => None,
        }
    }

    #[cfg(target_os = "macos")]
    fn picked_selection(&self) -> PublishedSelection {
        match self.focus {
            Focus::Terminal => {
                let tab = self.tabs.get(self.active);
                match tab.and_then(|t| Some((t.id, t.selection_range()?))) {
                    Some((id, (from, to))) => PublishedSelection::Terminal { id, from, to },
                    None => PublishedSelection::Nothing,
                }
            }
            Focus::Find
            | Focus::GlobalFind
            | Focus::Rename
            | Focus::InlineAgent
            | Focus::SettingsSearch
            | Focus::SettingsHcPath
            | Focus::SettingsAgentArgs => {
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
                let text = self.tabs.get(self.active)?.selected_text_lossy()?;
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

/// 构造 `tinc-app` 所用的字体集合（与 Winc `font_set` 保持一致的默认等宽回退与 CJK 语言提示）。
pub fn build_font_set(config: &Config) -> FontSet {
    let mut mono = configured_fonts(&config.editor_font);
    let ui = configured_fonts(&config.ui_font);
    let terminal = configured_fonts(&config.terminal_font);
    let terminal = if terminal == mono {
        Vec::new()
    } else {
        terminal
    };
    mono.extend(preferred_mono());
    let mut fonts = FontSet::default();
    fonts.mono = mono;
    fonts.ui = ui;
    fonts.weights.ui = FontWeight(
        config
            .ui_font_weight
            .unwrap_or(settings::DEFAULT_FONT_WEIGHT),
    );
    fonts.weights.mono = FontWeight(
        config
            .editor_font_weight
            .unwrap_or(settings::DEFAULT_FONT_WEIGHT),
    );
    fonts.cjk_language = (!cfg!(test))
        .then(crate::i18n::cjk_language)
        .flatten()
        .map(str::to_owned);
    let weight = config
        .terminal_font_weight
        .or(config.editor_font_weight)
        .unwrap_or(settings::DEFAULT_FONT_WEIGHT);
    let stack = FontStack::monospaced(terminal).weight(FontWeight(weight));
    let _ = fonts.add(stack);
    fonts
}

/// 返回排在配置等宽字体之后、系统等宽字体之前的首选等宽字体（对齐 Winc `preferred_mono`）。
fn preferred_mono() -> Vec<FontSpec> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let home = std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join("Library/Fonts"));
    let dirs = home
        .into_iter()
        .chain([std::path::PathBuf::from("/Library/Fonts")]);
    dirs.flat_map(|dir| {
        ["JetBrainsMono-Regular.ttf", "JetBrainsMono[wght].ttf"]
            .map(|file| FontSpec::Path(dir.join(file)))
    })
    .collect()
}

fn configured_fonts(configured: &Option<String>) -> Vec<FontSpec> {
    resolve_font_list(configured.as_deref())
        .into_iter()
        .map(|req| match req {
            winc_config::FontRequest::Name(name) => FontSpec::Name(name),
            winc_config::FontRequest::Path(path) => FontSpec::Path(path),
        })
        .collect()
}

fn palette_for(config: &Config, themes: &Themes, dark: bool) -> Arc<Palette> {
    let id = if dark {
        config.dark_theme.as_deref()
    } else {
        config.light_theme.as_deref()
    };
    let idx = themes.index(dark, id);
    Arc::clone(&themes.list(dark)[idx].palette)
}

/// 按 `terminal.theme` 计算终端窗格区域配色；设为 `Auto` 时跟随应用明暗模式 `app_dark`。
pub(crate) fn terminal_palette_for(
    config: &Config,
    themes: &Themes,
    app_dark: bool,
) -> Arc<Palette> {
    let dark = match config.terminal_theme.unwrap_or(ThemeChoice::Auto) {
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::Auto => app_dark,
    };
    palette_for(config, themes, dark)
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn terminal_theme_follows_app_or_overrides_independently() {
        let (themes, _) = Themes::load(None);
        let mut cfg = Config::default();

        // 默认 Auto：跟随应用明暗模式。
        assert_eq!(
            terminal_palette_for(&cfg, &themes, true),
            palette_for(&cfg, &themes, true)
        );
        assert_eq!(
            terminal_palette_for(&cfg, &themes, false),
            palette_for(&cfg, &themes, false)
        );

        // 强制深色终端：应用为浅色时仍返回深色主题。
        cfg.terminal_theme = Some(ThemeChoice::Dark);
        let forced_dark = terminal_palette_for(&cfg, &themes, false);
        assert_eq!(forced_dark, palette_for(&cfg, &themes, true));
        assert_ne!(forced_dark, palette_for(&cfg, &themes, false));

        // 强制浅色终端：应用为深色时仍返回浅色主题。
        cfg.terminal_theme = Some(ThemeChoice::Light);
        let forced_light = terminal_palette_for(&cfg, &themes, true);
        assert_eq!(forced_light, palette_for(&cfg, &themes, false));
        assert_ne!(forced_light, palette_for(&cfg, &themes, true));
    }

    #[test]
    fn tinc_app_size_stays_compact() {
        let size = std::mem::size_of::<TincApp>();
        println!("TincApp inline size = {size} B");
        assert!(
            size <= 4096,
            "TincApp inline size bloated to {size} B (budget <= 4096 B); box cold/heavy fields"
        );
    }
}

