//! `TincApp` 的装箱状态子结构（从 `app.rs` 拆出以缩小主实现文件）。

use super::*;

/// 右上角 Toast 的正文、级别、操作按钮与动画生命周期状态。
#[derive(Debug, Default)]
pub(crate) struct ToastState {
    /// 启动或运行期错误信息。
    pub(crate) error: Option<String>,
    /// 当前 Toast 的显式级别。
    pub(crate) level: NoticeLevel,
    /// 当前 Toast 的业务来源标记。
    pub(crate) tag: NoticeTag,
    /// 非致命提示浮条的自动消失时刻。
    pub(crate) until: Option<Instant>,
    /// Toast 出现时刻（用于滑入淡入动画）。
    pub(crate) entered: Option<Instant>,
    /// 正在原地淡出的 Toast `(正文, 可选操作按钮, 开始淡出时刻)`。
    pub(crate) leaving: Option<LeavingToast>,
    /// Toast 附带的可选操作按钮。
    pub(crate) action: Option<ToastAction>,
}

/// 后台「连接到…」探测完成后需要恢复弹出的菜单目标。
#[derive(Debug, Clone, Copy)]
pub(crate) enum PendingConnectPopup {
    Header(Rect),
    TabBar(f32, f32),
    #[cfg(not(target_os = "macos"))]
    AppMenu,
}

/// 本机 Agent / Shell / 连接菜单的按需探测缓存。
#[derive(Debug, Default)]
pub(crate) struct ProbeState {
    /// 本机已安装 AI Agent 的紧凑位掩码缓存。
    pub(crate) installed_agents_mask: u32,
    /// 本机已安装 AI Agent 是否至少完成过一次探测。
    pub(crate) agents_probed: bool,
    /// 首次点击「新建 Agent 终端」时暂存的按钮区域，待探测完成后自动弹出菜单。
    pub(crate) pending_new_agent_tab_menu: Option<Rect>,
    /// Agent 异步探测的开始时刻（驱动触发按钮的菊花动效）。
    pub(crate) agents_probe_started_at: Option<Instant>,
    /// 「连接到…」菜单所需的 `~/.ssh/config` 与 `hc` 可用性是否已探测。
    pub(crate) connect_probed: bool,
    /// 本地 Shell 列表是否已完成首次按需探测。
    pub(crate) shells_probed: bool,
    /// 本机探测到的可用 Shell 列表。
    pub(crate) shells: Vec<ShellChoice>,
    /// 首次触发连接/右键/应用菜单探测时暂存的待弹出目标。
    pub(crate) pending_connect_menu: Option<PendingConnectPopup>,
}

/// 高频滚动重绘请求的作用域类别；同一帧间隔内多次事件合并为一次分发。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollRedrawKind {
    /// 终端视口滚动（保留 `scroll_blit` 基线，走局部像素搬移规划）。
    Terminal,
    /// 设置正文滚动（整帧重建命中表，仅提交单矩形光栅脏区）。
    Settings,
    /// 其他滚动区域（标签栏、Agent 侧栏、命令面板、确认框详情等通用重绘）。
    Other,
}

impl ScrollRedrawKind {
    /// 合并同一帧间隔内的多个滚动来源；同类保持原路径，混合来源升级为通用整帧重绘。
    pub(crate) fn merge(self, other: Self) -> Self {
        if self == other { self } else { Self::Other }
    }
}

/// 渲染帧、防抖写盘、输入滚动与后台拉起等运行时定时状态。
#[derive(Debug, Default)]
pub(crate) struct RuntimeTimers {
    /// 等待窗口大小/位置动画稳定后再记录的截止时刻。
    pub(crate) frame_due: Option<Instant>,
    /// 会话状态变更后的防抖自动保存截止时刻。
    pub(crate) state_save_due: Option<Instant>,
    /// 配置变更后的防抖写回 `config.json` 截止时刻。
    pub(crate) config_save_due: Option<Instant>,
    /// 偏好变更后的防抖写回 `config.json` 截止时刻。
    pub(crate) prefs_save_due: Option<Instant>,
    /// 拖选超出视口上下边界时的下次自动滚动时刻。
    pub(crate) auto_scroll_at: Option<Instant>,
    /// 下一个后台标签页错峰拉起的预定时刻。
    pub(crate) deferred_tab_spawn_at: Option<Instant>,
    /// 延迟到下一个刷新周期触发的 PTY 重绘时刻（无 `DisplayLink` 时的退回路径）。
    pub(crate) pty_redraw_at: Option<Instant>,
    /// 是否有尚未在下一 `VSync` 帧绘制的 PTY 输出变更。
    pub(crate) pty_pending_redraw: bool,
    /// 高频滚动事件合并后的下一帧重绘截止时刻（跨平台定时唤醒，首选显示器刷新间隔）。
    pub(crate) scroll_redraw_at: Option<Instant>,
    /// 当前帧间隔内累计的滚动重绘类别；不同区域混合时升级为 `Other`。
    pub(crate) scroll_pending: Option<ScrollRedrawKind>,
    /// 当前帧待提交的局部脏区集合（默认 `None` 表示整帧；任何非局部重绘请求会升级为 `Full`）。
    pub(crate) frame_damage: super::frame_damage::FrameDamage,
    /// 整帧视图重建（完整命中表刷新）时仅提交给渲染器的单矩形光栅脏区。
    /// 用于设置页滚动：视图层保持整帧重建、不做命中表增量维护，只裁掉卡片/正文外的光栅与背景恢复。
    pub(crate) raster_damage_override: Option<cpui_render::Rect>,
    /// 上次 `renderer.draw` 返回 `false`（呈现缓冲忙）后安排的重试重绘时刻。
    pub(crate) retry_redraw_at: Option<Instant>,
    /// 上次绘制转菊花时的步进序号（CPUI 式 8 步/圈节拍，用于只在步进边界重绘）。
    pub(crate) last_spinner_step: Option<u64>,
}

/// 鼠标指针、拖动、连击判定与滚轮/捏合缩放的运行时状态。
#[derive(Debug)]
pub(crate) struct PointerState {
    /// 鼠标位置、键盘修饰键与 Option 键按下状态。
    pub(crate) input_state: Box<InputState>,
    /// 当前正在进行的拖动。
    pub(crate) drag: Drag,
    /// 上次鼠标上报的格子坐标。
    pub(crate) last_mouse_cell: Option<(u16, u16)>,
    /// 连击判定记录。
    pub(crate) last_click: Option<Click>,
    /// 顶栏空白处连击记录（双击缩放）。
    pub(crate) title_click: Option<Instant>,
    /// 左键按在顶栏/浮层一次性动作按钮上时记录的目标（松开仍在同一按钮才触发）。
    pub(crate) deferred_header_hit: Option<HeaderHit>,
    /// 左键按在确认弹窗按钮上时记录的目标（松开仍在同一按钮才触发）。
    pub(crate) deferred_confirm_hit: Option<ConfirmHit>,
    /// `⌘/Ctrl+滚轮` 缩放字号的累积量。
    pub(crate) wheel_zoom_acc: f32,
    /// 当前触控板手势是否从开始即处于字号缩放模式。
    pub(crate) wheel_zooming: bool,
    /// 双指捏合缩放字号的累积相对缩放量。
    pub(crate) pinch_acc: f32,
    /// 待确认的普通左键原地单击位置（用于松开时无拖动则移动命令行光标）。
    pub(crate) pending_click_move: Option<Point>,
    /// 当前正在进行矩形（列）选择的窗格编号。
    pub(crate) rect_select: Option<u16>,
}


/// 顶栏标签快捷编号（`1..9`）角标显隐状态机。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabNumberHints {
    #[default]
    Hidden,
    Armed(Instant),
    Shown,
}

/// 顶栏命中缓存、标签条滚动/布局与浮动工具栏过渡状态。
#[derive(Debug)]
pub(crate) struct HeaderState {
    /// 顶栏及查找条命中缓存。
    pub(crate) header_hits: Vec<(Rect, HeaderHit)>,
    /// 窗格右上角浮动工具栏最近一次滑入的窗格 ID 与时间戳。
    pub(crate) toolbar_entered: Option<(u16, Instant)>,
    /// 窗格右上角浮动工具栏离开时淡出的窗格 ID 与时间戳。
    pub(crate) toolbar_leaving: Option<(u16, Instant)>,
    /// 标签栏横向滚动量（逻辑像素）。
    pub(crate) tab_scroll: f32,
    /// 标签栏最大横向滚动量（逻辑像素）。
    pub(crate) tab_max_scroll: f32,
    /// 上一帧标签栏可见区域。
    pub(crate) tab_area: Rect,
    /// 上一帧各顶栏标签的绘制矩形（用于拖动排序）。
    pub(crate) tab_rects: Vec<Rect>,
    /// 按住切标签修饰键时顶栏 `1..9` 快捷编号角标状态。
    pub(crate) tab_number_hints: TabNumberHints,
    /// 悬停工具提示、链接检测、窗口控件与 Hint 模式状态。
    pub(crate) hover_state: Box<HoverState>,
    /// 右上角 Toast 的正文、级别、操作按钮与动画生命周期状态。
    pub(crate) toast: Box<ToastState>,
}


/// 远端 SSH 上传会话、通道与进度状态。
#[derive(Debug)]
pub(crate) struct PasteState {
    /// Tinc 主动发起的 SSH 窗格会话信息（用于连接复用与文件远端上传）。
    pub(crate) pane_ssh: HashMap<u16, paste::SshSession>,
    /// 后台远端文件上传事件发送端。
    pub(crate) paste_tx: mpsc::Sender<paste::PasteEvent>,
    /// 后台远端文件上传事件接收端。
    pub(crate) paste_rx: mpsc::Receiver<paste::PasteEvent>,
    /// 当前正在进行的 SSH 远端文件上传进度（由右上角 Toast 显示）。
    pub(crate) upload_progress: Option<Box<paste::UploadProgress>>,
    /// 远端上传任务递增序号（用于丢弃旧任务的延迟进度事件）。
    pub(crate) upload_seq: u64,
}


/// 浮层卡片出现动画时长（对齐 Winc `DIALOG_IN`）。
pub(crate) const CARD_IN: Duration = Duration::from_millis(220);
/// 浮层卡片关闭淡出动画时长（对齐 Winc `DIALOG_OUT`）。
pub(crate) const CARD_OUT: Duration = Duration::from_millis(150);

/// 居中浮层卡片关闭后的淡出鬼影快照（对齐 Winc `CardFx::closing`）。
pub(crate) struct CardGhost {
    pub(crate) leaving_at: Instant,
    pub(crate) rect: Rect,
    pub(crate) shot: cpui_render::Capture,
}

impl CardGhost {
    /// 当前是否仍在淡出动画周期内（含尾帧缓冲）。
    #[inline]
    pub(crate) fn is_active(&self, settle: Duration) -> bool {
        self.leaving_at.elapsed() < CARD_OUT + settle
    }
}

/// 居中浮层卡片的整卡图层缩放淡入/淡出动画状态（对齐 Winc `CardFx`）。
pub(crate) struct CardMotion {
    pub(crate) entered: Instant,
    /// 最近一帧卡片快照（逻辑像素，不含阴影），用于关闭后的图层淡出。
    pub(crate) shot: Option<(Rect, cpui_render::Capture)>,
    /// 淡入途中复用保存卡片下方背景（含阴影）的缓冲，淡入结束后释放。
    pub(crate) base: Option<cpui_render::Capture>,
}

impl CardMotion {
    pub(crate) fn new() -> Self {
        Self {
            entered: Instant::now(),
            shot: None,
            base: None,
        }
    }

    /// 当前是否仍在淡入动画周期内（含尾帧缓冲）。
    #[inline]
    pub(crate) fn is_entering(&self, settle: Duration) -> bool {
        self.entered.elapsed() < CARD_IN + settle
    }

    /// 关闭卡片时将末帧快照转为淡出鬼影（关闭动效或尚未捕获快照时返回 `None`）。
    pub(crate) fn into_ghost(mut self, animations: bool) -> Option<CardGhost> {
        if !animations {
            return None;
        }
        let (rect, shot) = self.shot.take()?;
        Some(CardGhost {
            leaving_at: Instant::now(),
            rect,
            shot,
        })
    }
}

/// 悬停工具提示、链接检测、窗口控件与 Hint 模式状态。
#[derive(Debug)]
pub(crate) struct HoverState {
    /// 当前鼠标悬停的顶栏按钮/标签。
    pub(crate) hover: Option<HeaderHit>,
    /// 按钮悬停工具提示状态。
    pub(crate) tooltip: TooltipState,
    /// 当前鼠标悬停的拆分分隔线序号。
    pub(crate) hover_split: Option<usize>,
    /// 当前鼠标悬停的活动标签内窗格 ID。
    pub(crate) hover_pane: Option<u16>,
    /// 当前鼠标悬停的命令块色带序号。
    pub(crate) hover_band: Option<usize>,
    /// 当前鼠标是否悬停在吸顶命令行上。
    pub(crate) hover_sticky: bool,
    /// 当前按住 `⌘` 悬停的链接（OSC 8 或纯文本网址）。
    pub(crate) hover_link: Option<HoveredLink>,
    /// 上一次悬停链接检测的缓存键。
    pub(crate) hover_link_key: Option<(u16, u64, usize, bool)>,
    /// 右键菜单打开时命中的链接/文件路径目标（执行或关闭时清空）。
    pub(crate) context_menu_link: Option<LinkTarget>,
    /// 键盘 URL/路径 Hint 模式状态（`⇧⌘U`）。
    pub(crate) link_hints: Option<LinkHintState>,
}


/// 标签恢复、待新建/待错峰拉起队列与崩溃回放等会话生命周期状态。
pub(crate) struct SessionLifecycle {
    /// 最近关闭的标签工作目录栈（最多保留 10 条，供 `⇧⌘T` 恢复）。
    pub(crate) closed_tabs: Vec<Vec<u8>>,
    /// 待新建的终端队列。
    pub(crate) pending_spawns: Vec<PendingSpawn>,
    /// 恢复会话时后台标签页的错峰/按需拉起队列。
    pub(crate) deferred_tab_spawns: std::collections::VecDeque<tabs::DeferredTabSpawn>,
    /// 启动待恢复的单窗口会话（握手完成后应用）。
    pub(crate) restore_state: Option<Box<state::SavedWindow>>,
    /// 已建好 Spawn 但尚在后台读取崩溃回放的窗格（等 `ReplayReady` 后发出）。
    pub(crate) pending_replays: HashMap<u16, PendingReplaySpawn>,
    /// 远端/容器会话按环境隔离的最近访问目录（仅进程内保留）。
    pub(crate) remote_recent_dirs: HashMap<String, Vec<String>>,
}


/// 标签重命名、终端查找与跨窗格全局查找状态。
pub(crate) struct SearchState {
    /// 正在重命名的标签 `(tab_id, field)`。
    pub(crate) rename: Option<Box<(u16, TextField)>>,
    /// 查找条状态。
    pub(crate) find: Option<Box<TermFind>>,
    /// 统一命令面板浮层状态（`>` 命令 / 无前缀目录 / `@` 标签 / `/` 全局查找 / `:` 命令块 / `~` 连接）。
    pub(crate) command_palette: Option<Box<super::palette::CommandPaletteState>>,
    /// 命令面板关闭后的淡出鬼影快照（对齐 Winc `CardFx::closing`）。
    pub(crate) command_palette_leaving: Option<CardGhost>,
    /// 本次会话最近通过命令面板执行的命令下标（空查询时置顶展示）。
    pub(crate) recent_palette_cmds: Vec<usize>,
    /// 跨窗口共享的最近搜索词与最近远程连接主机历史。
    pub(crate) shared_history: Box<SharedHistory>,
}


/// 显示器刷新间隔、窗口最小化/遮挡与绘制时间缓存。
pub(crate) struct WindowCache {
    /// 按当前显示器刷新率缓存的帧间隔（默认 60Hz）。
    pub(crate) frame_interval: Duration,
    /// 当前窗口是否运行在 Wayland 后端（滚动与连续过渡动画交由合成器帧回调驱动）。
    pub(crate) wayland_frame_callback: bool,
    /// 缓存的窗口最小化状态。
    pub(crate) minimized: bool,
    /// 缓存的窗口完全遮挡状态（`WindowEvent::Occluded`）。
    pub(crate) occluded: bool,
    /// 上一次执行 `redraw` 的时刻。
    pub(crate) last_draw: Option<Instant>,
    /// 已同步给 `Renderer::set_occluded` 的隐藏状态。
    pub(crate) renderer_occluded: bool,
    /// 已同步给 `Renderer::set_foreground` 的前台状态（`None` 表示尚未同步）。
    pub(crate) renderer_foreground: Option<bool>,
}

/// 后台检查更新、下载安装与更新日志的异步结果通道。
pub(crate) struct UpdateChannels {
    /// 后台检查更新结果接收端。
    pub(crate) check_rx: Option<mpsc::Receiver<update::UpdateCheckResult>>,
    /// 后台更新下载与安装结果接收端。
    pub(crate) download_rx: Option<mpsc::Receiver<update::UpdateDownloadMessage>>,
    /// 后台按需拉取当前版本更新日志接收端。
    pub(crate) notes_rx: Option<mpsc::Receiver<update::ReleaseNotesResult>>,
}


/// 窗格语义标签、OSC 标题缓存、锁定与写入/响铃提示等运行时状态。
pub(crate) struct PaneUiState {
    /// 已处理过默认自动折叠的 `acp-tty` 工具块 `(pane_id, block_id)`。
    pub(crate) dsh_seen_tool_blocks: HashSet<(u16, u32)>,
    /// 窗格语义标签映射表（`pane_id -> tag`）。
    pub(crate) pane_tags: HashMap<u16, String>,
    /// 各窗格在空闲 Shell 状态下最近一次 OSC 标题。
    pub(crate) pane_shell_titles: HashMap<u16, String>,
    /// 各窗格在命令/Agent 运行期间设置的 OSC 标题。
    pub(crate) pane_command_titles: HashMap<u16, String>,
    /// 已锁定的窗格编号集合。
    pub(crate) locked_panes: HashSet<u16>,
    /// 本机处于 `root` 提权（如 `sudo` / `su`）前台进程的窗格编号集合。
    pub(crate) elevated_panes: HashSet<u16>,
    /// 外部写入高亮记录（`pane_id -> 写入时刻`）。
    pub(crate) external_writes: HashMap<u16, Instant>,
    /// 终端响铃视觉闪烁记录（`pane_id -> 响铃时刻`）。
    pub(crate) bell_flashes: HashMap<u16, Instant>,
}


/// 多文件拖入 SSH 窗格时的批次聚合状态（校验目标主机未变更后才触发上传）。
pub(crate) struct PendingSshDrops {
    pub(crate) pane_id: u16,
    pub(crate) target_key: String,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) due: Instant,
}

/// Agent 面板节流、批准冷却、SSH 拖入批次与菜单/链接探测等辅助运行时缓存。
pub(crate) struct RuntimeCaches {
    /// Agent 面板最近一次因 `Frame` 触发缓存失效的时刻。
    pub(crate) last_agent_panel_frame_inval: Option<Instant>,
    /// Agent 面板因 `Frame` 节流延迟到窗口尾帧补刷的到期时刻。
    pub(crate) agent_panel_inval_due: Option<Instant>,
    /// Agent 面板「一键批准」点击后的短冷却截止时刻。
    pub(crate) approve_cooldowns: HashMap<u16, Instant>,
    /// 多文件拖入 SSH 窗格时的短时间批次聚合。
    pub(crate) pending_ssh_drops: Option<PendingSshDrops>,
    /// 其他已打开的普通终端窗口 `(window_key, 显示标题)`。
    pub(crate) other_windows: Vec<(u32, String)>,
    /// 本窗口最近已处理的后台链接探测代数。
    pub(crate) last_link_probe_gen: u64,
    /// 后台检查更新、下载安装与更新日志的异步结果通道。
    pub(crate) update_channels: Box<UpdateChannels>,
    /// 渲染、防抖保存与输入滚动等运行时定时状态。
    pub(crate) timers: Box<RuntimeTimers>,
    /// 本机探测结果与待弹出菜单。
    pub(crate) probes: Box<ProbeState>,
    /// 终端/历史请求编号、未完成请求与事件驱动 IPC 等待者簿记。
    pub(crate) request_state: Box<RequestState>,
    /// 文本/滚动条缓存、临时缓冲、窗口刷新缓存与性能采样等渲染辅助状态。
    pub(crate) render_cache: Box<RenderCache>,
    /// 远端 SSH 主机能力探测缓存与远端文件预览通道。
    pub(crate) remote_collab: Box<remote_collab::RemoteCollabState>,
    /// macOS「减弱动态效果」系统设置的短 TTL 缓存，避免绘制热路径每行/每帧都查 `NSWorkspace`。
    #[cfg(target_os = "macos")]
    pub(crate) reduce_motion_cache: std::cell::Cell<Option<(Instant, bool)>>,
}


/// 终端标签、与标签平行的嵌套分屏布局树及当前活动标签下标。
pub(crate) struct TabsState {
    /// 已打开的终端标签。
    pub(crate) tabs: Vec<TermTab>,
    /// 与 `tabs` 平行维护的嵌套分屏布局树与单窗格最大化状态。
    pub(crate) split_layouts: Vec<TabLayout>,
    /// 当前活动标签下标。
    pub(crate) active: usize,
    /// 标签恢复、待新建/待错峰拉起队列与崩溃回放会话生命周期状态。
    pub(crate) session_lifecycle: Box<SessionLifecycle>,
    /// 窗格语义标签、标题缓存、锁定/写入/响铃等窗格运行时状态。
    pub(crate) pane_ui: Box<PaneUiState>,
    /// 顶栏命中缓存、标签条滚动/布局、悬停/链接/Hint 状态与 Toast 生命周期。
    pub(crate) header_state: Box<HeaderState>,
    /// 标签重命名、查找条、全局查找浮层与跨窗口共享历史。
    pub(crate) search_state: Box<SearchState>,
    /// Agent 状态总览边栏及行内快捷指令状态。
    pub(crate) agent_panel: crate::app::agent_panel::AgentPanelUi,
}

/// 终端/Pane 历史请求编号、未完成请求与事件驱动 IPC 等待者簿记。
pub(crate) struct RequestState {
    /// 下一个终端编号。
    pub(crate) next_id: u16,
    /// 下一个历史行请求编号。
    pub(crate) next_request: u32,
    /// 尚未返回的历史行请求：`req_id -> (tab_id, kind)`。
    pub(crate) requests: HashMap<u32, (u16, ReqKind)>,
    /// 正在等待窗格状态/命令完成的事件驱动 IPC 请求。
    pub(crate) ipc_waiters: Vec<IpcWaiter>,
}


/// `TincApp` 的窗口生命周期、渲染与传输就绪标志。
pub(crate) struct WindowFlags {
    /// 是否需要重绘。
    pub(crate) dirty: bool,
    /// `tinc-pty` 握手是否完成。
    pub(crate) ready: bool,
    /// 辅助进程是否意外退出（展示重启按钮）。
    pub(crate) crashed: bool,
    /// 当前窗口是否为全局下拉终端。
    pub(crate) is_quick_terminal: bool,
    /// 当前窗口是否为独立单例设置窗口。
    pub(crate) is_settings_window: bool,
    /// 是否已请求关闭窗口。
    pub(crate) should_close: bool,
    /// 后台预热的 `tinc-pty` 传输仍在握手阶段。
    pub(crate) prewarm_pending: bool,
    /// 窗口是否持有键盘焦点。
    pub(crate) focused: bool,
    /// 全局下拉终端是否处于隐藏状态（用于停帧与渲染器 occluded 同步）。
    pub(crate) quick_hidden: bool,
}


/// 窗口逻辑尺寸、稳定化的窗口框架与圆角半径。
pub(crate) struct WindowGeometry {
    /// 窗口渲染逻辑尺寸（已除以 `ui_zoom`，用于界面布局）。
    pub(crate) window_size: (f32, f32),
    /// 最近一次稳定记录的窗口逻辑尺寸与位置。
    pub(crate) window_frame: Option<WindowFrame>,
    /// 上一次观测到的窗口全屏状态（用于检测系统触发的全屏切换并及时落盘）。
    pub(crate) last_fullscreen: bool,
    /// 当前窗口四角圆角半径。
    pub(crate) corner_radii: [f32; 4],
}

/// 鼠标位置、键盘修饰键与 Option 键按下状态。
#[derive(Debug)]
pub(crate) struct InputState {
    /// 当前鼠标位置（逻辑像素）。
    pub(crate) mouse: (f32, f32),
    /// 当前键盘修饰键状态。
    pub(crate) modifiers: ModifiersState,
    /// 当前按住的左/右 Option 键状态。
    pub(crate) option_side: (bool, bool),
}


/// 共享主题、系统明暗、配色、字体与文本度量等外观状态。
pub struct ThemeState {
    /// 共享主题列表（内置 + 用户主题）。
    pub(crate) themes: Arc<Themes>,
    /// 当前系统外观是否为深色。
    pub(crate) system_dark: bool,
    /// 当前配色。
    pub(crate) palette: Arc<Palette>,
    /// 终端窗格区域配色。
    pub(crate) terminal_palette: Arc<Palette>,
    /// 字号与行高。
    pub(crate) fonts: ViewFonts,
    /// 字体度量。
    pub(crate) metrics: TextMetrics,
}


/// 文本/滚动条缓存、绘制临时缓冲、窗口刷新缓存与渲染性能采样器等渲染辅助状态。
pub(crate) struct RenderCache {
    /// 显示器刷新、遮挡/最小化与绘制时间缓存。
    pub(crate) window_cache: Box<WindowCache>,
    /// 顶栏与侧边栏文本测量/截断的帧间缓存。
    pub(crate) text_cache: std::cell::RefCell<crate::view::TextLayoutCache>,
    /// 渲染/绘制热路径复用缓冲。
    pub(crate) scratch: Box<ScratchState>,
    /// 窗口内所有滚动条的每帧轨道登记与过渡状态。
    pub(crate) scrollbars: geometry::ScrollbarUiState,
    /// 当前正在绘制的帧是否为局部重绘（供 `view::draw` 守门与命中表复用）。
    pub(crate) partial_frame: bool,
    /// 上一帧右上角 Toast（上传进度卡与消息/下载 Toast）含阴影外扩的外包矩形，供局部重绘与 `scroll_blit` 复用。
    pub(crate) toast_damage_rect: Option<Rect>,
    /// 顶栏中带呼吸动画的状态圆点槽位（按 `tab_id` 分键存储，避免首尾标签外包盒膨胀与旧圆点残留）。
    pub(crate) animated_header_dots: AnimatedDotSlots,
    /// 左侧 Agent 边栏中带呼吸动画的状态圆点槽位（按 `pane_id` 分键存储）。
    pub(crate) animated_sidebar_dots: AnimatedDotSlots,
    /// 上一帧打开设置浮层时是否存在卡片外浮层（或背景快照不可用），确保关闭后至少整窗清理一次。
    pub(crate) prev_frame_had_settings_outer_overlay: bool,
    /// 活动指示器（转菊花 / 不确定进度条）注册与 CPUI 式节拍。
    pub(crate) activity: super::activity::ActivityRegistry,
    /// 顶栏/侧栏行级视觉差分缓存。
    pub(crate) visual_diff: super::visual_diff::VisualDiff,
    /// 设置页当前页可见的通用设置行 `(key, rect)`，由整帧绘制时记录供行级视觉差分复用。
    pub(crate) settings_row_rects: Vec<(crate::app::settings::SettingKey, Rect)>,
    /// 最近一次整帧设置页绘制时的布局几何签名（页面/搜索/滚动/窗口/主题/字号/语言）。
    pub(crate) settings_row_layout_geom: Option<u64>,
    /// 终端视口像素搬移与单窗格局部行增量重绘状态。
    pub(crate) scroll_blit: super::scroll_blit::ScrollBlitState,
    /// 按需启用的渲染性能采样器（`TINC_PERF`）。
    pub(crate) perf: Option<Box<perf::PerfStats>>,
}

/// 按 ID 分键记录呼吸状态圆点的局部脏区矩形（同一键内合并外包盒，不同键保持独立矩形）。
#[derive(Default)]
pub(crate) struct AnimatedDotSlots(std::cell::RefCell<Vec<(u16, Rect)>>);

impl AnimatedDotSlots {
    /// 清空全部已记录槽位（整帧绘制开始时调用）。
    pub(crate) fn clear_all(&self) {
        self.0.borrow_mut().clear();
    }

    /// 清除单个键的记录（局部重绘某标签/侧栏行时调用，确保状态消退后不残留旧圆点脏区）。
    pub(crate) fn clear_key(&self, key: u16) {
        self.0.borrow_mut().retain(|(k, _)| *k != key);
    }

    /// 将非空矩形并入指定键对应的脏区槽位。
    pub(crate) fn record_union(&self, key: u16, rect: Rect) {
        if !(rect.w > 0.0 && rect.h > 0.0) {
            return;
        }
        let mut slots = self.0.borrow_mut();
        if let Some((_, prev)) = slots.iter_mut().find(|(k, _)| *k == key) {
            *prev = super::frame_damage::union_rect(*prev, rect);
        } else {
            slots.push((key, rect));
        }
    }

    /// 当前已记录的键数量。
    pub(crate) fn len(&self) -> usize {
        self.0.borrow().len()
    }

    /// 计算所有槽位的联合外包盒（仅在槽位数超出局部脏区预算时作退化兜底）。
    pub(crate) fn union_all(&self) -> Option<Rect> {
        let slots = self.0.borrow();
        let mut acc: Option<Rect> = None;
        for &(_, rect) in slots.iter() {
            acc = Some(match acc {
                None => rect,
                Some(prev) => super::frame_damage::union_rect(prev, rect),
            });
        }
        acc
    }

    /// 将每个键的独立脏区矩形写入 `damage`。
    pub(crate) fn add_to_damage(&self, damage: &mut super::frame_damage::FrameDamage) {
        let slots = self.0.borrow();
        for &(_, rect) in slots.iter() {
            damage.add_rect(rect);
        }
    }
}


/// macOS 平台相关渲染与窗口状态。
pub(crate) struct PlatformState {
    /// macOS 14+ 显示器刷新同步链接。
    #[cfg(target_os = "macos")]
    pub(crate) display_link: Option<crate::macos::DisplayLink>,
    /// 显示链接当前是否处于运行状态。
    #[cfg(target_os = "macos")]
    pub(crate) display_link_running: bool,
    /// 首次按需创建 `DisplayLink` 失败后标记为不可用。
    #[cfg(target_os = "macos")]
    pub(crate) display_link_unavailable: bool,
    /// macOS 窗口红绿灯管理器。
    #[cfg(target_os = "macos")]
    pub(crate) traffic_lights: Option<crate::macos::TrafficLights>,
    /// 已公开给 macOS 辅助功能接口的选区标识。
    #[cfg(target_os = "macos")]
    pub(crate) published_selection: Option<PublishedSelection>,
    /// 持有 `text_input` 返回的 `InputContext`，确保窗口存活期间 `firstRectForCharacterRange:` 与延迟初始化有效。
    #[cfg(target_os = "macos")]
    pub(crate) text_input: Option<std::rc::Rc<crate::macos::InputContext>>,
    /// 非 macOS 自绘顶栏窗口控制按钮排布（跟随 GTK/GNOME `button-layout`）。
    #[cfg(not(target_os = "macos"))]
    pub(crate) window_controls: crate::linux_chrome::WindowControls,
    /// Linux 门户文件对话框打开期间持有的父窗口导出守卫（关闭时在主线程释放）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) portal_parent: Option<crate::portal::ParentWindow>,
    /// Wayland 客户端四边同步外阴影子表面（非 Wayland 或不支持子表面时为 `None`）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) wayland_shadow: Option<crate::wayland_shadow::WaylandShadow>,
    /// 复用的 X11 XIM 唤醒代理，避免每帧重新分配 `Arc`。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) xim_proxy: Option<crate::winc::WindowProxy>,
}

/// 跨窗口共享的最近搜索词与最近远程连接主机历史。
pub(crate) struct SharedHistory {
    /// 跨窗口共享的最近搜索词列表（最新的在前）。
    pub(crate) search_history: Vec<String>,
    /// 跨窗口共享的最近连接远程主机列表（最新的在前）。
    pub(crate) recent_remotes: Vec<String>,
    /// 跨窗口共享的最近连接交互式 SSH 目标列表（最新的在前）。
    pub(crate) recent_ssh_targets: Vec<String>,
    /// 跨窗口共享的本机终端最近访问目录列表（最新的在前）。
    pub(crate) recent_local_dirs: Vec<String>,
    /// 最近一次成功检查更新的 Unix 时间戳（秒，0 表示尚未检查）。
    pub(crate) last_update_check_secs: u64,
    /// 是否已向用户展示过一次性的 `tinc` 命令 / Agent Skill 安装提示。
    pub(crate) agent_setup_prompted: bool,
    /// 全局最近使用或新添加的快捷指令目标 Agent。
    pub(crate) last_inline_agent: Option<crate::app::inline_agent::InlineAgentTarget>,
}


/// `tinc-pty` 传输客户端与守护进程连接池。
pub(crate) struct TransportState {
    /// `tinc-pty` 客户端传输层（直连管道或本地保活守护进程）。
    pub(crate) client: Option<helper::PtyTransport>,
    /// 同窗混排与跨版本守护进程连接池。
    pub(crate) daemon_pool: Box<helper::DaemonPool>,
    /// 远端 SSH 上传会话、通道与当前进度状态。
    pub(crate) paste_state: Box<PasteState>,
}


/// 窗口句柄、渲染器、字体系统、剪贴板和外壳桥接等窗口宿主依赖。
pub(crate) struct WindowHost {
    /// 窗口编号（由外壳分配，用于 `TINC_WINDOW` 环境变量与 IPC 标识）。
    pub(crate) window_key: u32,
    /// CPUI 渲染器。
    pub(crate) renderer: Option<Box<Renderer>>,
    /// 系统窗口句柄。
    pub(crate) window: Option<Arc<Window>>,
    /// 窗口内非阻塞确认浮层。
    pub(crate) confirm: Option<Box<ConfirmDialog>>,
    /// 确认浮层关闭后的淡出鬼影快照。
    pub(crate) confirm_leaving: Option<CardGhost>,
    /// 窗口内自绘多级弹出菜单（非 macOS 替代原生 `NSMenu`）。
    pub(crate) popup_menu: Option<Box<popup_menu::PopupMenu>>,
    /// 字体系统与字形缓存。
    pub(crate) font_system: FontSystem,
    /// 剪贴板句柄。
    pub(crate) clipboard: Option<Clipboard>,
    /// 唤醒辅助进程消息处理的回调。
    pub(crate) wake: Arc<dyn Fn() + Send + Sync>,
    /// 向外壳事件循环发送异步通知的统一桥接器。
    pub(crate) shell: crate::shell::ShellBridge,
    /// 窗口逻辑尺寸、稳定化的窗口框架与圆角半径。
    pub(crate) window_geometry: Box<WindowGeometry>,
    /// macOS 平台相关渲染与窗口状态。
    pub(crate) platform_state: Box<PlatformState>,
    /// 重绘/就绪/崩溃/窗口类型/关闭/焦点与预热等窗口生命周期标志。
    pub(crate) flags: Box<WindowFlags>,
}


/// 本窗口的配置文件基线、已应用快照，以及最近一次由外壳广播的设置版本与设置基线。
#[derive(Debug)]
pub(crate) struct SettingsSync {
    /// 上次从文件读写时的配置快照（用于增量写回 `config.json`）。
    pub(crate) saved_config: Box<Config>,
    /// 上一次已应用配置快照（避免先改配置后漏检变更）。
    pub(crate) applied_config: Box<Config>,
    /// 最近一次收到外壳广播时的设置版本号。
    pub(crate) base_rev: u64,
    /// 本窗口递增的设置变更序号（用于丢弃乱序旧事件）。
    pub(crate) change_seq: u64,
    /// 本窗口最近一次收到外壳广播时的配置快照。
    pub(crate) base_config: Box<Config>,
    /// 本窗口最近一次收到外壳广播时的偏好快照。
    pub(crate) base_prefs: crate::app::settings::TincPrefs,
    /// 本窗口最近一次收到外壳广播时的搜索历史与最近远程主机快照。
    pub(crate) base_shared_history: crate::app::state::SharedUiState,
}

/// 窗口提交给外壳的完整设置变更：基准快照用于计算字段级差异，当前快照用于提交。
#[derive(Debug)]
pub(crate) struct SettingsChange {
    /// 发起变更的窗口编号。
    pub(crate) window_key: u32,
    /// 本窗口递增的设置变更序号。
    pub(crate) change_seq: u64,
    /// 本窗口变更时已接收到的外壳设置版本。
    pub(crate) base_rev: u64,
    /// 当前配置。
    pub(crate) config: Box<Config>,
    /// 当前偏好。
    pub(crate) prefs: crate::app::settings::TincPrefs,
    /// 当前配置改动前的基准配置。
    pub(crate) base_config: Box<Config>,
    /// 当前偏好改动前的基准偏好。
    pub(crate) base_prefs: crate::app::settings::TincPrefs,
    /// 发起窗口的已安装 Agent 列表。
    pub(crate) installed_agents: Vec<crate::agent::AgentKind>,
    /// 发起窗口的 Agent 探测是否完成且仍在进行中状态为否。
    pub(crate) agents_ready: bool,
    /// 当前搜索历史与最近远程主机。
    pub(crate) shared_history: crate::app::state::SharedUiState,
    /// 当前共享历史改动前的基准快照。
    pub(crate) base_shared_history: crate::app::state::SharedUiState,
    /// 发起窗口是否已有渲染器（用于决定其他窗口是否需要重载字体）。
    pub(crate) source_has_renderer: bool,
}

/// Tinc 独立交互偏好与当前生效快捷键查找表。
#[derive(Debug)]
pub(crate) struct PreferenceState {
    /// Tinc 独立交互偏好（`config.json` 的 `"tinc"` 节）。
    pub(crate) prefs: crate::app::settings::TincPrefs,
    /// 当前生效的快捷键查找表（`Arc` 共享）。
    pub(crate) shortcuts: Arc<crate::app::shortcuts::ShortcutMap>,
    /// 配置/偏好/hc/共享历史的同步基线、已应用快照与版本信息。
    pub(crate) settings_sync: Box<SettingsSync>,
}

#[cfg(test)]
mod tests {
    use super::AnimatedDotSlots;
    use cpui_render::Rect;

    #[test]
    fn animated_dot_slots_clear_key_and_union_per_key() {
        let slots = AnimatedDotSlots::default();
        slots.record_union(1, Rect::new(10.0, 10.0, 12.0, 12.0));
        slots.record_union(1, Rect::new(30.0, 10.0, 12.0, 12.0));
        slots.record_union(2, Rect::new(500.0, 10.0, 12.0, 12.0));
        assert_eq!(slots.len(), 2);

        slots.clear_key(1);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots.union_all(), Some(Rect::new(500.0, 10.0, 12.0, 12.0)));
    }
}
