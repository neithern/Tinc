//! Agent 状态总览左侧边栏（参考 Winc 左侧边栏交互）：
//! 支持折叠/展开、平滑滑动、拖拽调宽、按紧急度排序、一键批准与防外部写入锁定。

use crate::app::terminal::TabMark;
use crate::i18n::{is_en, locale, tr};
use super::*;

mod cache;
use cache::{
    extract_pane_summary, refresh_tab_header_map_in_place, retain_live_snapshots,
    upsert_snapshot_in_place,
};
#[cfg(test)]
use cache::refresh_tab_header_map;


/// 左侧 Agent 总览边栏默认宽度（逻辑像素）。
pub(crate) const DEFAULT_SIDEBAR_WIDTH: f32 = 260.0;
/// 左侧 Agent 总览边栏展开/收起滑动动画时长。
pub(crate) const SIDEBAR_ANIM: Duration = Duration::from_millis(160);
/// 浮层（Toast 与窗格小网格）滑入淡入动画时长（对齐 Winc `POPUP_IN`）。
pub(crate) const POPUP_IN: Duration = Duration::from_millis(150);
/// 浮层原地淡出动画时长（对齐 Winc `POPUP_OUT`）。
pub(crate) const POPUP_OUT: Duration = Duration::from_millis(110);
/// 是否播放状态小圆点呼吸动画（聚焦 12 FPS + 圆点级局部脏区，失焦 0 FPS 静态实心，并与光标闪烁合并局部帧）。
pub(crate) const AGENT_STATUS_DOT_BREATHING: bool = true;
/// Agent 状态圆点呼吸动画聚焦节流帧间隔（~12fps，1.25s–1.5s 周期下肉眼平滑且显著降低唤醒功耗）。
pub(crate) const AGENT_STATUS_ANIM_INTERVAL: Duration = Duration::from_millis(83);
/// Agent 状态圆点呼吸动画失焦节流帧间隔（失焦已停帧回落为静态实心，此处保留作兜底常数）。
pub(crate) const AGENT_STATUS_ANIM_INTERVAL_UNFOCUSED: Duration = Duration::from_millis(100);

/// 根据窗口聚焦状态返回 Agent 状态动画节流帧间隔（聚焦 83ms / ~12 FPS，失焦停帧）。
pub(crate) const fn agent_status_anim_interval(focused: bool) -> Duration {
    if focused {
        AGENT_STATUS_ANIM_INTERVAL
    } else {
        AGENT_STATUS_ANIM_INTERVAL_UNFOCUSED
    }
}

/// 统一的 Agent 视觉状态（面板条目、顶部标签、多窗格浮窗、顶栏开关角标四处完全同源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentVisualState {
    /// 等待用户批准 / 回答 / 认证（查看后仍保持，直到脱离阻塞或人工提交）。
    Blocked,
    /// 出错未读（查看后转为 `Idle`）。
    Error,
    /// 正在运行（含 1.5s 启发式滞回窗口内）。
    Working,
    /// 刚完成未读（查看或人工输入后转为 `Idle`）。
    DoneUnread,
    /// 空闲或已读完成。
    Idle,
    /// 窗格进程已退出。
    Ended,
}

impl AgentVisualState {
    /// 是否驱动小图标动画（仅 `Working` 与 `Blocked`）。
    pub(crate) const fn is_animated(self) -> bool {
        matches!(self, Self::Working | Self::Blocked)
    }

    /// 聚合优先级：`Blocked > Error > Working > DoneUnread > Idle/Ended`。
    pub(crate) const fn priority(self) -> u8 {
        match self {
            Self::Blocked => 4,
            Self::Error => 3,
            Self::Working => 2,
            Self::DoneUnread => 1,
            Self::Idle | Self::Ended => 0,
        }
    }

    /// 是否需要在标签或顶栏角标上展示状态指示点。
    pub(crate) const fn is_attention(self) -> bool {
        self.priority() > 0
    }
}

/// 统一的 Agent 状态圆点配色（Codex / Antigravity 视觉语义）。
pub(crate) fn agent_state_dot_color(
    p: &crate::theme::Palette,
    state: AgentVisualState,
) -> Option<cpui_render::Color> {
    match state {
        AgentVisualState::Blocked => Some(p.warning),
        AgentVisualState::Error => Some(p.error),
        AgentVisualState::Working => Some(p.accent),
        AgentVisualState::DoneUnread => Some(p.git_added),
        AgentVisualState::Idle | AgentVisualState::Ended => None,
    }
}

/// 统一从窗格结束态与快照派生 `AgentVisualState`（供侧边栏、浮动预览与命令面板共用）。
pub(crate) fn pane_visual_state(
    pane: &TermTab,
    snap: Option<&PaneAgentSnapshot>,
) -> AgentVisualState {
    snap.map_or(
        if pane.ended.is_some() {
            AgentVisualState::Ended
        } else {
            AgentVisualState::Idle
        },
        |s| s.visual_state,
    )
}

/// 统一解析 Agent 面板、顶部标签页、多窗格悬停浮窗与关闭确认框的窗格标题（零堆分配）：
/// - 有非空 OSC 标题时直接返回 OSC 标题；
/// - 无 OSC 标题时优先返回已识别的 Agent 名称，否则回退 `fallback_label`。
pub(crate) fn resolve_agent_pane_heading<'a>(
    agent: Option<&'a str>,
    osc_title: &'a str,
    fallback_label: &'a str,
) -> &'a str {
    let title = osc_title.trim();
    if !title.is_empty() {
        title
    } else if let Some(a) = agent {
        a
    } else {
        fallback_label
    }
}

/// 单个窗格的统一 Agent 状态快照（一次刷新生成，供四处 UI 共享读取）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneAgentSnapshot {
    pub pane_id: u16,
    pub agent_kind: Option<crate::agent::AgentKind>,
    pub agent_name: Option<String>,
    pub visual_state: AgentVisualState,
    pub raw_state: Option<StatusState>,
    pub status_kind: Option<StatusKind>,
    pub progress: Option<u8>,
    pub summary: String,
}

/// 按 `pane_id` 维护的原生状态跃迁跟踪器（仅用于后台 `Working -> Idle/None` 的未读完成态标记）。
#[derive(Debug, Clone, Default)]
pub(crate) struct PaneStatusTracker {
    pub last_state: Option<StatusState>,
    pub unread_done: bool,
}

/// 视觉状态机单步推进结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisualTransition {
    pub visual_state: AgentVisualState,
    pub raw_state: Option<StatusState>,
    /// 本步是否首次由 `Working` 跃迁为未读完成（用于去重触发一次通知）。
    pub became_done_unread: bool,
}

/// 快照同步后的变更摘要，供后台 150ms / 滞回唤醒判断是否需要重绘（保持 P0-3 零空转）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SnapshotSyncOutcome {
    pub panel_changed: bool,
    pub header_changed: bool,
}

impl SnapshotSyncOutcome {
    pub(crate) const fn needs_redraw(self, panel_visible: bool) -> bool {
        self.header_changed || (panel_visible && self.panel_changed)
    }
}

/// Agent 状态总览边栏内的可点击命中项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentPanelHit {
    /// 右边缘分隔线拖拽热区（调整宽度 / 双击重置）。
    Resize,
    /// 关闭边栏按钮（选目标模式下取消发送）。
    Close,
    /// 选中并聚焦指定窗格行（选目标模式下直接发送载荷）。
    Row(u16),
    /// 选目标模式下行右侧发送图标按钮。
    SendTarget(u16),
    /// 快捷发送 `y` 回车以批准 `blocked` 窗格。
    Approve(u16),
    /// 浮动窗格小网格中的单个窗格格子（点击直接定位到该窗格）。
    PaneCell(u16),
    /// 浮动窗格小网格内格子右下角的一键批准按钮（直接发送 `y`/回车）。
    PaneCellApprove(u16),
    /// 浮动窗格小网格面板本体或过渡桥（保持浮层展开并阻止点击穿透）。
    Popover(usize),
    /// 边栏空白主体（阻止点击穿透到终端）。
    Sidebar,
}

/// Agent 徽标图标来源（内置官方图标或自定义双字母徽标）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentBadgeIcon {
    Builtin(crate::agent::AgentKind),
    Custom(String),
}

/// 零堆分配借用版 Agent 徽标图标来源（供渲染热路径复用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentBadgeIconRef<'a> {
    Builtin(crate::agent::AgentKind),
    Custom(&'a str),
}

impl AgentBadgeIcon {
    pub(crate) fn as_ref(&self) -> AgentBadgeIconRef<'_> {
        match self {
            Self::Builtin(kind) => AgentBadgeIconRef::Builtin(*kind),
            Self::Custom(name) => AgentBadgeIconRef::Custom(name.as_str()),
        }
    }
}

/// 从单窗格快照零分配借用解析统一 Agent 徽标图标（内置优先，其次自定义 Agent 名称）。
pub(crate) fn snapshot_badge_icon_ref(snap: &PaneAgentSnapshot) -> Option<AgentBadgeIconRef<'_>> {
    snap.agent_kind.map(AgentBadgeIconRef::Builtin).or_else(|| {
        snap.agent_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(AgentBadgeIconRef::Custom)
    })
}

/// 从单窗格快照解析统一拥有版 Agent 徽标图标（内置优先，其次自定义 Agent 名称）。
pub(crate) fn snapshot_badge_icon(snap: &PaneAgentSnapshot) -> Option<AgentBadgeIcon> {
    snapshot_badge_icon_ref(snap).map(|icon| match icon {
        AgentBadgeIconRef::Builtin(kind) => AgentBadgeIcon::Builtin(kind),
        AgentBadgeIconRef::Custom(name) => AgentBadgeIcon::Custom(name.to_owned()),
    })
}

/// Agent 状态总览边栏单行条目高度与行间距（逻辑像素，供绘制与键盘滚动共用）。
pub(crate) const AGENT_PANEL_ROW_H: f32 = 36.0;
pub(crate) const AGENT_PANEL_ROW_GAP: f32 = 4.0;

/// 总览边栏中展示的单条快照（普通模式与选目标模式均按窗格平铺）。
#[derive(Debug, Clone)]
pub(crate) struct AgentPanelEntry {
    pub pane_id: u16,
    pub tab_idx: usize,
    pub is_active: bool,
    pub agent_icon: Option<AgentBadgeIcon>,
    pub has_agent: bool,
    pub visual_state: AgentVisualState,
    pub progress: Option<u8>,
    pub status_kind: Option<StatusKind>,
    /// 仅当 `visual_state == Idle` 时回退显示的命令块状态小点。
    pub mark: Option<TabMark>,
    /// 预格式化的单行标题（随缓存复用，避免每帧 `format!` / `clone`）。
    pub heading: String,
    pub ended: bool,
    pub priority: u8,
    pub env_name: Option<&'static str>,
}

/// 顶栏单个标签中展示的单个 Agent 窗格徽标（图标 + 该窗格自身视觉状态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabAgentBadge {
    pub icon: AgentBadgeIcon,
    pub visual_state: AgentVisualState,
}

/// 顶栏单个标签最多并排展示的 Agent 徽标数（按状态优先级与当前聚焦窗格排序）。
pub(crate) const MAX_TAB_AGENT_BADGES: usize = 3;

/// 顶栏单个标签的缓存元数据（各 Agent 窗格徽标与统一聚合视觉状态），由单窗格快照派生。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TabHeaderMeta {
    pub agent_badges: Vec<TabAgentBadge>,
    pub visual_state: Option<AgentVisualState>,
}

/// 首次检测到本地运行中 Agent 时，需要提示用户安装的本机组件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentSetupNeeded {
    pub install_cli: bool,
    pub install_skill: bool,
}

impl AgentSetupNeeded {
    pub(crate) const fn any(self) -> bool {
        self.install_cli || self.install_skill
    }
}

/// 根据缺失组件组合生成简洁的双语 Toast 引导文案。
pub(crate) fn agent_setup_prompt_text(needed: AgentSetupNeeded) -> &'static str {
    match (needed.install_cli, needed.install_skill) {
        (true, true) => tr(
            "安装 tinc 命令与 Agent Skill，让 Agent 可直接控制终端",
            "Install the tinc CLI and Agent Skill so Agents can control Tinc",
        ),
        (true, false) => tr(
            "安装 tinc 命令，让 Agent 可直接控制终端",
            "Install the tinc CLI so Agents can control Tinc",
        ),
        (false, true) => tr(
            "安装 Agent Skill，让 Agent 可直接控制终端",
            "Install the Agent Skill so Agents can control Tinc",
        ),
        (false, false) => "",
    }
}

/// 待执行后台静默探测的未知本机 Agent 候选。
enum UnknownProbeCandidate {
    Osc7501 { cmd: String, osc_app: String },
}

impl UnknownProbeCandidate {
    fn cmd(&self) -> &str {
        let Self::Osc7501 { cmd, .. } = self;
        cmd
    }
}

/// 后台探测完成后对发现结果的处置方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscoveredAgentDisposition {
    /// 条件允许，立即展示「一键添加」Toast。
    Show,
    /// 被高优先级 Toast 等临时状态遮挡，保留结果稍后展示。
    Defer,
    /// 模式禁止、重复、超上限或设置窗口，丢弃结果。
    Drop,
}

fn classify_discovered_agent(
    mode: settings::AgentAutoDetectMode,
    is_settings_window: bool,
    blocking_toast: bool,
    has_room: bool,
    duplicate: bool,
) -> DiscoveredAgentDisposition {
    let allowed_by_mode = match mode {
        settings::AgentAutoDetectMode::Off => false,
        settings::AgentAutoDetectMode::Osc7501 => true,
    };
    if !allowed_by_mode || is_settings_window || !has_room || duplicate {
        return DiscoveredAgentDisposition::Drop;
    }
    if blocking_toast {
        DiscoveredAgentDisposition::Defer
    } else {
        DiscoveredAgentDisposition::Show
    }
}

/// Agent 状态总览左侧边栏状态。
pub(crate) struct AgentPanelUi {
    /// 终端行内 `?` 快捷指令状态、跨窗格草稿与历史。
    pub(crate) inline_agent: Box<crate::app::inline_agent::InlineAgentState>,
    /// 边栏是否展开。
    pub open: bool,
    /// 边栏宽度（逻辑像素）。
    pub width: f32,
    /// 是否因「发送给 Agent」多目标选择而临时自动展开（发送或取消后自动收起）。
    pub auto_opened_for_pick: bool,
    /// 展开/收起滑动动画 `(起始比例, 开始时刻)`。
    pub motion: Option<(f32, Instant)>,
    /// 当前键盘/鼠标选中的列表下标（选目标模式下用于键盘导航）。
    pub selected: usize,
    /// 列表纵向滚动偏移（逻辑像素）。
    pub scroll: f32,
    /// 最大滚动距离（绘制时更新）。
    pub max_scroll: f32,
    /// 列表可见高度（绘制时更新，用于键盘导航自动滚动到选中项）。
    pub list_height: f32,
    /// 若由「发送给 Agent」在多 Agent 场景下打开，则暂存待注入文本。
    pub pending_payload: Option<String>,
    /// 当前鼠标悬停命中项。
    pub hover: Option<AgentPanelHit>,
    /// 本帧绘制的命中区域列表（先加入的优先命中）。
    pub hits: Vec<(Rect, AgentPanelHit)>,
    /// 当前顶部标签栏多窗格小网格锚点 `(tab_idx, anchor_rect)`。
    pub popover_anchor: Option<(usize, Rect)>,
    /// 当前多窗格小网格开始滑入淡入的时刻 `(tab_idx, started_at)`。
    pub popover_entered: Option<(usize, Instant)>,
    /// 离开后正在原地淡出的多窗格小网格 `(tab_pane_id, anchor_rect, left_at)`。
    /// 存代表窗格 ID 而非 `tab_idx`，避免关闭或重排标签时误画其他标签布局。
    pub popover_leaving: Option<(u16, Rect, Instant)>,
    /// 缓存的窗格总览列表，避免悬停/滚动/侧边栏动画帧重复扫描终端行并排序分配。
    pub(crate) cached_entries: Vec<AgentPanelEntry>,
    /// `cached_entries` 是否需要重建。
    cache_dirty: bool,
    /// 上次构建 `cached_entries` 时的视图键 `(active, active_pane_id, picking_target, locale)`。
    cached_key: (usize, Option<u16>, bool, winc_i18n::Locale),
    /// 统一的单窗格快照缓存（按 `pane_id` 索引），供四处 UI 共享读取。
    snapshots_dirty: bool,
    /// 当前 `cached_snapshots` 是否已采集完整 `summary`（仅面板或浮窗展开时按需构建）。
    summaries_populated: bool,
    pub(super) cached_snapshots: HashMap<u16, PaneAgentSnapshot>,
    /// `sync_agent_snapshots` 复用的存活窗格 ID 临时缓冲，避免每 150ms 重建 `HashSet`。
    scratch_live_ids: Vec<u16>,
    /// `sync_agent_snapshots` 复用的存活标签 ID 临时缓冲，避免每 150ms 重建 `HashMap`。
    scratch_tab_ids: Vec<u16>,
    /// 按 `pane_id` 索引的原生状态跃迁跟踪器。
    status_trackers: HashMap<u16, PaneStatusTracker>,
    /// 缓存的顶栏各标签 Agent 图标与聚合视觉状态（按 `tab.id` 索引，由快照聚合）。
    cached_tab_headers: HashMap<u16, TabHeaderMeta>,
    /// 状态指示动画的连续相位基准时刻。
    anim_epoch: Instant,
    /// 本次运行已执行过 `--help` 参数提取的未知命令集合（每个命令至多探测一次）。
    probed_unknown_cmds: std::collections::HashSet<String>,
    /// 后台静默探测自定义 Agent 的结果通道（`None` 表示探测无结果）。
    discovery_probe_rx: Option<std::sync::mpsc::Receiver<Option<settings::prefs::CustomAgentConfig>>>,
    /// 探测已完成但被高优先级 Toast 暂时遮挡的发现结果；遮挡解除后再弹一次「一键添加」Toast。
    pub(super) pending_discovered_agent: Option<settings::prefs::CustomAgentConfig>,
    /// 本次运行是否已触发过一次性 `tinc` 命令 / Agent Skill 缺失探测。
    agent_setup_probe_started: bool,
    /// 后台检查 `tinc` 命令 / Agent Skill 是否缺失的结果通道。
    agent_setup_probe_rx: Option<std::sync::mpsc::Receiver<AgentSetupNeeded>>,
    /// Agent 终端右侧会话历史大纲与悬停目录浮窗状态（装箱存储，不增加 `TincApp` 体积）。
    pub(crate) session_history: Box<super::session_history::SessionHistoryUi>,
}

impl Default for AgentPanelUi {
    fn default() -> Self {
        Self {
            inline_agent: Box::default(),
            open: false,
            width: DEFAULT_SIDEBAR_WIDTH,
            auto_opened_for_pick: false,
            motion: None,
            selected: 0,
            scroll: 0.0,
            max_scroll: 0.0,
            list_height: 0.0,
            pending_payload: None,
            hover: None,
            hits: Vec::new(),
            popover_anchor: None,
            popover_entered: None,
            popover_leaving: None,
            cached_entries: Vec::new(),
            cache_dirty: true,
            cached_key: (usize::MAX, None, false, winc_i18n::Locale::ZhCn),
            snapshots_dirty: true,
            summaries_populated: false,
            cached_snapshots: HashMap::new(),
            scratch_live_ids: Vec::new(),
            scratch_tab_ids: Vec::new(),
            status_trackers: HashMap::new(),
            cached_tab_headers: HashMap::new(),
            anim_epoch: Instant::now(),
            probed_unknown_cmds: std::collections::HashSet::new(),
            discovery_probe_rx: None,
            pending_discovered_agent: None,
            agent_setup_probe_started: false,
            agent_setup_probe_rx: None,
            session_history: Box::default(),
        }
    }
}

impl AgentPanelUi {
    /// 从持久化窗口快照恢复侧边栏展开状态与宽度。
    pub(crate) fn restore_layout(&mut self, open: bool, width: Option<f32>) {
        self.open = open;
        if let Some(w) = width {
            self.width = w.max(crate::theme::MIN_PANEL_WIDTH);
        }
        self.motion = None;
    }

    /// 命中测试边栏内坐标。
    pub(crate) fn hit_at(&self, x: f32, y: f32) -> Option<AgentPanelHit> {
        self.hits
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|&(_, hit)| hit)
    }

    /// 返回指定命中项的绘制区域，用于悬停工具提示锚点定位。
    pub(crate) fn rect_of(&self, target: AgentPanelHit) -> Option<Rect> {
        self.hits
            .iter()
            .find(|&&(_, hit)| hit == target)
            .map(|&(rect, _)| rect)
    }

    /// 滚动列表。
    pub(crate) fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll - dy).clamp(0.0, self.max_scroll);
    }
}

impl TincApp {
    /// 使统一 Agent 快照、面板条目、顶栏角标与标签头元数据缓存失效（窗格内容/状态/标签/锁/顺序变化时调用）。
    pub(crate) fn invalidate_agent_panel_cache(&mut self) {
        self.tabs_state.agent_panel.snapshots_dirty = true;
        self.tabs_state.agent_panel.cache_dirty = true;
    }

    /// 标记指定窗格为已读：同步设置 `tab.status_seen = true`、清除 `unread_done`，
    /// 并使 Agent 快照缓存失效，保证标签与面板红/绿未读点即时熄灭。
    pub(crate) fn mark_pane_seen(&mut self, pane_id: u16) {
        let mut changed = false;
        if let Some(pane) = self.pane_by_id_mut(pane_id) {
            if !pane.status_seen || super::ipc_ops::pane_effective_mark(pane).is_some() {
                changed = true;
            }
            pane.mark_seen();
        }
        if let Some(st) = self.tabs_state.agent_panel.status_trackers.get_mut(&pane_id)
            && st.unread_done
        {
            st.unread_done = false;
            changed = true;
        }
        if changed {
            self.invalidate_agent_panel_cache();
        }
    }

    /// 记录用户向窗格主动发送输入（键盘/粘贴/快捷回复）：
    /// 仅在存在未读态时修改状态并失效缓存，避免普通打字每字符触发全窗格重扫。
    pub(crate) fn note_manual_pane_input(&mut self, pane_id: u16) {
        let mut changed = false;
        if let Some(pane) = self.pane_by_id_mut(pane_id) {
            if !pane.status_seen || super::ipc_ops::pane_effective_mark(pane).is_some() {
                changed = true;
            }
            pane.mark_seen();
            if pane
                .status
                .as_ref()
                .is_some_and(|s| matches!(s.state, StatusState::Error | StatusState::Done))
            {
                pane.status = None;
                changed = true;
            }
        } else {
            return;
        }

        if let Some(tracker) = self.tabs_state.agent_panel.status_trackers.get_mut(&pane_id)
            && tracker.unread_done
        {
            tracker.unread_done = false;
            changed = true;
        }

        if changed {
            self.invalidate_agent_panel_cache();
        }
    }

    /// 是否存在需要驱动小圆点动画的状态（`Working`、`Blocked` 或非 Agent 普通终端 `Busy`）。
    pub(crate) fn has_animated_agent_status(&self) -> bool {
        if !AGENT_STATUS_DOT_BREATHING {
            return false;
        }
        has_animated_snapshot(self.tabs_state.agent_panel.cached_snapshots.values())
            || self.tabs_state.tabs.iter().any(|group| {
                group.panes().any(|pane| {
                    !self
                        .pane_agent_snapshot(pane.id)
                        .is_some_and(|s| s.agent_name.is_some())
                        && super::ipc_ops::pane_effective_mark(pane) == Some(TabMark::Busy)
                })
            })
    }

    /// 当前帧里是否真的能看到带动画的状态点；不可见的后台标签不驱动整窗重绘。
    pub(crate) fn has_visible_animated_agent_status(&self) -> bool {
        if !AGENT_STATUS_DOT_BREATHING {
            return false;
        }
        if self.window_host.flags.is_settings_window || self.settings.open {
            return false;
        }
        // 多窗格浮窗展示/退场期间保持静态圆点，避免浮窗作为阻断浮层将呼吸动画拖成整帧重绘。
        if self.tabs_state.agent_panel.popover_anchor.is_some()
            || self.tabs_state.agent_panel.popover_leaving.is_some()
        {
            return false;
        }
        if self.tabs_state.agent_panel.open {
            return self.has_animated_agent_status();
        }
        self.tabs_state.header_state.header_hits.iter().any(|(_, hit)| {
            let HeaderHit::Tab(i) = hit else {
                return false;
            };
            let Some(tab) = self.tabs_state.tabs.get(*i) else {
                return false;
            };
            let meta = self.tab_header_meta(tab.id);
            meta.is_some_and(header_meta_has_animated_badge)
                || (meta.is_none_or(|m| m.agent_badges.is_empty())
                    && super::ipc_ops::group_effective_mark(tab) == Some(TabMark::Busy))
        })
    }

    /// 返回当前 Agent 状态图标动画的连续相位（秒）。
    pub(crate) fn agent_status_anim_phase(&self) -> f32 {
        self.tabs_state.agent_panel.anim_epoch.elapsed().as_secs_f32()
    }

    /// 当前是否有需要展示窗格摘要的界面（侧边栏或顶部多窗格浮窗）。
    fn needs_agent_summary(&self) -> bool {
        self.tabs_state.agent_panel.open
            || self.tabs_state.agent_panel.popover_anchor.is_some()
            || self.tabs_state.agent_panel.popover_leaving.is_some()
    }

    /// 一次遍历原地刷新全部窗格的 `PaneAgentSnapshot`，并派生更新：
    /// 1) 顶栏各标签 `TabHeaderMeta`；
    /// 2) 顶栏边栏按钮角标 `cached_attention`；
    /// 3) 清理已关闭窗格的 `PaneStatusTracker`；
    /// 4) 对首次 `Working -> Idle/None` 的后台窗格去重触发一次提示音/系统通知。
    pub(crate) fn sync_agent_snapshots(&mut self) -> SnapshotSyncOutcome {
        let need_summary = self.needs_agent_summary();
        if !self.tabs_state.agent_panel.snapshots_dirty
            && (!need_summary || self.tabs_state.agent_panel.summaries_populated)
        {
            return SnapshotSyncOutcome::default();
        }
        let now = Instant::now();
        let mut live_ids = std::mem::take(&mut self.tabs_state.agent_panel.scratch_live_ids);
        live_ids.clear();
        let mut panel_changed = false;
        let mut newly_done_notifies: Vec<(Option<String>, String)> = Vec::new();
        let mut probe_candidate: Option<UnknownProbeCandidate> = None;
        let mut saw_local_agent = false;
        let detect_mode = self.prefs_state.prefs.agent_auto_detect;
        let can_probe_unknown = !self.window_host.flags.is_settings_window
            && detect_mode != settings::AgentAutoDetectMode::Off
            && self.tabs_state.agent_panel.discovery_probe_rx.is_none()
            && self.tabs_state.agent_panel.pending_discovered_agent.is_none()
            && self.prefs_state.prefs.custom_agents.len() < settings::prefs::MAX_CUSTOM_AGENTS;

        for tab in &self.tabs_state.tabs {
            for pane in tab.split_order() {
                live_ids.push(pane.id);
                let is_viewed = self.is_pane_viewed(pane.id);
                let inline_running = self.tabs_state.agent_panel.inline_agent.sync_running_pane(
                    pane.id,
                    pane.ended.is_some(),
                    ipc_ops::is_idle_shell_prompt(pane),
                    now,
                );
                let eff = ipc_ops::effective_status(pane);
                let raw_state = match eff.as_ref().map(|s| s.state) {
                    None | Some(StatusState::Idle) if inline_running => Some(StatusState::Working),
                    other => other,
                };
                let tracker = self
                    .tabs_state.agent_panel
                    .status_trackers
                    .entry(pane.id)
                    .or_default();
                let transition = resolve_pane_visual_state(
                    pane.ended.is_some(),
                    raw_state,
                    pane.status_seen,
                    is_viewed,
                    tracker,
                );
                let (agent_kind, agent_name) =
                    match ipc_ops::pane_agent_info_with_custom(pane, &self.prefs_state.prefs.custom_agents) {
                        Some((kind, name)) => (kind, Some(name.to_owned())),
                        None => (None, None),
                    };
                if agent_name.is_some()
                    && pane.remote_target.is_none()
                    && !self.pane_has_ssh_control(pane.id)
                    && !ipc_ops::is_remote_or_container_pane(pane)
                {
                    saw_local_agent = true;
                }
                // 未知本机 Agent 发现：依据 OSC 7501 `app` 提取候选。
                if can_probe_unknown
                    && agent_kind.is_none()
                    && pane.remote_target.is_none()
                    && !self.pane_has_ssh_control(pane.id)
                    && !ipc_ops::is_remote_or_container_pane(pane)
                    && let Some((cmd, osc_app)) = ipc_ops::osc7501_unknown_agent_candidate(
                        pane,
                        &self.prefs_state.prefs.custom_agents,
                    )
                    && probe_candidate.is_none()
                    && !self
                        .tabs_state
                        .agent_panel
                        .probed_unknown_cmds
                        .contains(&cmd.to_ascii_lowercase())
                {
                    probe_candidate = Some(UnknownProbeCandidate::Osc7501 { cmd, osc_app });
                }
                if transition.became_done_unread {
                    newly_done_notifies.push((agent_name.clone(), pane.label().to_owned()));
                }
                let status_ref = eff.as_ref();
                let status_kind = if transition.visual_state == AgentVisualState::Blocked {
                    status_ref.and_then(|s| s.kind)
                } else {
                    None
                };
                let progress = if matches!(
                    transition.visual_state,
                    AgentVisualState::Working | AgentVisualState::Blocked | AgentVisualState::Error
                ) {
                    status_ref.and_then(|s| s.progress)
                } else {
                    None
                };
                // 懒计算 `summary`：仅在面板或浮窗可见时拼接原生 OSC 7501 `title`/`msg`，平时零分配。
                let summary = extract_pane_summary(status_ref, need_summary);

                let snap = PaneAgentSnapshot {
                    pane_id: pane.id,
                    agent_kind,
                    agent_name,
                    visual_state: transition.visual_state,
                    raw_state: transition.raw_state,
                    status_kind,
                    progress,
                    summary,
                };
                if upsert_snapshot_in_place(&mut self.tabs_state.agent_panel.cached_snapshots, snap) {
                    panel_changed = true;
                }
            }
        }

        if retain_live_snapshots(&mut self.tabs_state.agent_panel.cached_snapshots, &live_ids) {
            panel_changed = true;
        }
        self.tabs_state.agent_panel
            .status_trackers
            .retain(|id, _| live_ids.contains(id));
        self.tabs_state.agent_panel
            .inline_agent
            .running_panes
            .retain(|e| live_ids.contains(&e.pane_id));
        self.tabs_state.agent_panel.scratch_live_ids = live_ids;
        self.sync_session_history_live_panes();

        let mut tab_ids = std::mem::take(&mut self.tabs_state.agent_panel.scratch_tab_ids);
        let header_changed = refresh_tab_header_map_in_place(
            &mut self.tabs_state.agent_panel.cached_tab_headers,
            &mut tab_ids,
            self.tabs_state.tabs.iter().map(|tab| {
                (
                    tab.id,
                    aggregate_tab_header_meta(tab, &self.tabs_state.agent_panel.cached_snapshots),
                )
            }),
        );
        self.tabs_state.agent_panel.scratch_tab_ids = tab_ids;

        self.tabs_state.agent_panel.snapshots_dirty = false;
        self.tabs_state.agent_panel.summaries_populated = need_summary;
        if panel_changed {
            self.tabs_state.agent_panel.cache_dirty = true;
        }

        for (agent_name, tab_label) in newly_done_notifies {
            self.notify_background_done(agent_name.as_deref(), &tab_label);
        }
        self.maybe_start_discovered_agent_probe(probe_candidate);
        if saw_local_agent
            && !self.window_host.flags.is_settings_window
            && !self.tabs_state.search_state.shared_history.agent_setup_prompted
            && !self.tabs_state.agent_panel.agent_setup_probe_started
        {
            self.start_agent_setup_probe();
        }

        SnapshotSyncOutcome {
            panel_changed,
            header_changed,
        }
    }

    /// 针对未配置的本机 Agent 启动后台静默探测（依据 OSC 7501 `app` 提取参数）。
    fn maybe_start_discovered_agent_probe(&mut self, candidate: Option<UnknownProbeCandidate>) {
        let Some(candidate) = candidate else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let probed_key = candidate.cmd().to_ascii_lowercase();
        let wake = Arc::clone(&self.window_host.wake);
        if crate::worker::run_blocking(move || {
            let UnknownProbeCandidate::Osc7501 { cmd, osc_app } = candidate;
            let discovered = Some(settings::prefs::probe_discovered_agent_cli(&cmd, &osc_app));
            let _ = tx.send(discovered);
            wake();
        }) {
            self.tabs_state
                .agent_panel
                .probed_unknown_cmds
                .insert(probed_key);
            self.tabs_state.agent_panel.discovery_probe_rx = Some(rx);
        }
    }

    /// 判断当前是否已有需要保留的高优先级 Toast（避免 Agent 发现 / 首次安装提示覆盖重要提示）。
    fn has_blocking_agent_toast(&self, defer_for_discovered: bool) -> bool {
        if self.tabs_state.header_state.toast.error.is_none() {
            return false;
        }
        if self.tabs_state.header_state.toast.tag != NoticeTag::Default {
            return true;
        }
        matches!(
            self.tabs_state
                .header_state
                .toast
                .action
                .as_ref()
                .map(|a| &a.kind),
            Some(
                ToastActionKind::ShowUpdateNotes { .. }
                    | ToastActionKind::RelaunchApp(_)
                    | ToastActionKind::WriteClipboard(_)
            )
        ) || (defer_for_discovered
            && matches!(
                self.tabs_state
                    .header_state
                    .toast
                    .action
                    .as_ref()
                    .map(|a| &a.kind),
                Some(ToastActionKind::AddDiscoveredAgent(_))
            ))
    }

    /// 评估当前状态是否可展示已发现的自定义 Agent。
    fn discovered_agent_disposition(
        &self,
        config: &settings::prefs::CustomAgentConfig,
    ) -> DiscoveredAgentDisposition {
        classify_discovered_agent(
            self.prefs_state.prefs.agent_auto_detect,
            self.window_host.flags.is_settings_window,
            self.has_blocking_agent_toast(false),
            self.prefs_state.prefs.custom_agents.len() < settings::prefs::MAX_CUSTOM_AGENTS,
            ipc_ops::has_custom_agent(
                &self.prefs_state.prefs.custom_agents,
                &config.name,
                &config.command,
            ),
        )
    }

    /// 展示「一键添加」发现 Toast。
    fn show_discovered_agent_notice(&mut self, config: settings::prefs::CustomAgentConfig) {
        let msg = crate::i18n::tr_fmt!(
            "检测到未配置的 Agent「{}」",
            "Detected unconfigured Agent \"{}\""
            ; config.name
        );
        let btn_label = tr("一键添加", "Add");
        self.show_notice_with_action(
            NoticeLevel::Info,
            msg,
            ToastAction {
                label: btn_label.to_owned(),
                kind: ToastActionKind::AddDiscoveredAgent(config),
            },
            Duration::from_secs(10),
        );
    }

    /// 轮询后台静默探测结果；若被高优先级 Toast 暂时遮挡则暂存待展示，不丢失结果。
    pub(crate) fn poll_discovered_agent_probe(&mut self) -> bool {
        let Some(rx) = self.tabs_state.agent_panel.discovery_probe_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(Some(config)) => {
                self.tabs_state.agent_panel.discovery_probe_rx = None;
                match self.discovered_agent_disposition(&config) {
                    DiscoveredAgentDisposition::Show => {
                        self.show_discovered_agent_notice(config);
                        true
                    }
                    DiscoveredAgentDisposition::Defer => {
                        self.tabs_state.agent_panel.pending_discovered_agent = Some(config);
                        false
                    }
                    DiscoveredAgentDisposition::Drop => false,
                }
            }
            Ok(None) => {
                self.tabs_state.agent_panel.discovery_probe_rx = None;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.tabs_state.agent_panel.discovery_probe_rx = None;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
        }
    }

    /// 遮挡解除后补弹此前暂存的发现结果；返回是否展示了 Toast。
    pub(super) fn try_show_pending_discovered_agent(&mut self) -> bool {
        let disposition = match self.tabs_state.agent_panel.pending_discovered_agent.as_ref() {
            Some(config) => self.discovered_agent_disposition(config),
            None => return false,
        };
        match disposition {
            DiscoveredAgentDisposition::Show => {
                let Some(config) = self.tabs_state.agent_panel.pending_discovered_agent.take()
                else {
                    return false;
                };
                self.show_discovered_agent_notice(config);
                true
            }
            DiscoveredAgentDisposition::Defer => false,
            DiscoveredAgentDisposition::Drop => {
                self.tabs_state.agent_panel.pending_discovered_agent = None;
                false
            }
        }
    }

    /// 首次在本地窗格检测到运行中 Agent 时，在后台一次性检查缺失的 `tinc` 命令（macOS）与 Agent Skill。
    fn start_agent_setup_probe(&mut self) {
        self.tabs_state.agent_panel.agent_setup_probe_started = true;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = Arc::clone(&self.window_host.wake);
        if crate::worker::run_blocking(move || {
            let install_skill = !crate::agent::is_skill_installed();
            #[cfg(target_os = "macos")]
            let install_cli = crate::shell_command::placement().is_some()
                && matches!(
                    crate::shell_command::current_status(),
                    crate::shell_command::InstallStatus::NotInstalled
                        | crate::shell_command::InstallStatus::Outdated
                );
            #[cfg(not(target_os = "macos"))]
            let install_cli = false;
            let _ = tx.send(AgentSetupNeeded {
                install_cli,
                install_skill,
            });
            wake();
        }) {
            self.tabs_state.agent_panel.agent_setup_probe_rx = Some(rx);
        }
    }

    /// 轮询后台一次性 `tinc` 命令 / Agent Skill 探测结果，缺失时弹出非阻塞 Toast 并记住已提示。
    pub(crate) fn poll_agent_setup_probe(&mut self) -> bool {
        if self.tabs_state.agent_panel.agent_setup_probe_rx.is_none()
            || self.has_blocking_agent_toast(true)
        {
            return false;
        }
        let Some(rx) = self.tabs_state.agent_panel.agent_setup_probe_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(needed) => {
                self.tabs_state.agent_panel.agent_setup_probe_rx = None;
                if needed.any()
                    && !self.window_host.flags.is_settings_window
                    && !self.tabs_state.search_state.shared_history.agent_setup_prompted
                {
                    self.tabs_state.search_state.shared_history.agent_setup_prompted = true;
                    self.notify_settings_changed();
                    self.show_notice_with_action(
                        NoticeLevel::Info,
                        agent_setup_prompt_text(needed).to_owned(),
                        ToastAction {
                            label: tr("一键安装", "Install").to_owned(),
                            kind: ToastActionKind::InstallAgentSetup {
                                install_cli: needed.install_cli,
                                install_skill: needed.install_skill,
                            },
                        },
                        Duration::from_secs(12),
                    );
                    return true;
                }
                false
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.tabs_state.agent_panel.agent_setup_probe_rx = None;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
        }
    }

    /// 响应首次运行 Agent 的 Toast「一键安装」：复用现有 Skill 与 macOS `tinc` 命令安装链路。
    pub(in crate::app) fn run_agent_setup_install(
        &mut self,
        install_cli: bool,
        install_skill: bool,
    ) {
        if install_skill {
            self.settings
                .spawn_toggle_agent_skill(true, Arc::clone(&self.window_host.wake));
        }
        #[cfg(target_os = "macos")]
        let (cli_needs_auth, cli_err) = if install_cli {
            use crate::shell_command::InstallStatus;
            if self.settings.shell_command_status == InstallStatus::Installed {
                self.settings.shell_command_status = InstallStatus::NotInstalled;
            }
            self.toggle_shell_command();
            if self.settings.shell_command_busy {
                (true, None)
            } else if self.settings.shell_command_status != InstallStatus::Installed {
                let err = self
                    .settings
                    .shell_command_notice
                    .as_ref()
                    .map(|(msg, _)| msg.clone())
                    .unwrap_or_else(|| {
                        tr("安装 tinc 命令失败", "Failed to install tinc command").to_owned()
                    });
                (false, Some(err))
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };
        #[cfg(not(target_os = "macos"))]
        let (cli_needs_auth, cli_err): (bool, Option<String>) = {
            let _ = install_cli;
            (false, None)
        };
        if let Some(err) = cli_err {
            self.show_notice_level(NoticeLevel::Warning, err);
            return;
        }
        let (level, msg) = if cli_needs_auth {
            (
                NoticeLevel::Info,
                tr(
                    "请在系统授权框中确认安装 tinc 命令",
                    "Confirm the macOS prompt to install the tinc command",
                ),
            )
        } else if install_cli && install_skill {
            (
                NoticeLevel::Info,
                tr(
                    "正在安装 tinc 命令与 Agent Skill",
                    "Installing tinc command and Agent Skill",
                ),
            )
        } else if install_cli {
            (
                NoticeLevel::Success,
                tr("已安装 tinc 命令", "Installed tinc command"),
            )
        } else {
            (
                NoticeLevel::Info,
                tr("正在安装 Agent Skill", "Installing Agent Skill"),
            )
        };
        self.show_notice_level(level, msg.to_owned());
    }

    /// 响应 Toast「一键添加」：直接写入后台已验证通过的自定义 Agent 配置（零延迟）。
    pub(crate) fn add_discovered_agent(&mut self, config: settings::prefs::CustomAgentConfig) {
        if self.prefs_state.prefs.custom_agents.len() >= settings::prefs::MAX_CUSTOM_AGENTS {
            self.show_notice_level(
                NoticeLevel::Warning,
                tr("自定义 Agent 数量已达上限", "Custom Agent limit reached").to_owned(),
            );
            return;
        }
        let name = config.name.clone();
        if !ipc_ops::has_custom_agent(
            &self.prefs_state.prefs.custom_agents,
            &config.name,
            &config.command,
        ) {
            if config.supports_inline() {
                self.tabs_state
                    .search_state
                    .shared_history
                    .last_inline_agent =
                    Some(super::inline_agent::InlineAgentTarget::Custom(config.name.clone()));
            }
            self.prefs_state.prefs.custom_agents.push(config);
            self.apply_prefs_change(true);
            self.tabs_state.agent_panel.snapshots_dirty = true;
            self.tabs_state.agent_panel.cache_dirty = true;
        }
        self.show_notice_level(
            NoticeLevel::Success,
            crate::i18n::tr_fmt!(
                "已添加自定义 Agent「{name}」",
                "Added custom Agent \"{name}\""
            ),
        );
    }

    /// 后台窗格从 `Working` 跃迁为未读完成态时按 `prefs.agent_notify` 触发一次去重提醒。
    fn notify_background_done(&mut self, agent_name: Option<&str>, tab_label: &str) {
        if !self.window_host.flags.focused {
            self.request_attention();
        }
        match self.prefs_state.prefs.agent_notify {
            settings::AgentNotifyMode::Off => {}
            settings::AgentNotifyMode::Sound => {
                crate::app::play_notification_sound(&self.prefs_state.prefs.agent_notify_sound);
            }
            settings::AgentNotifyMode::System => {
                let title = agent_name
                    .filter(|v| !v.is_empty())
                    .unwrap_or(if tab_label.is_empty() {
                        "Tinc"
                    } else {
                        tab_label
                    });
                let body = tr("任务已完成", "Task completed");
                crate::app::post_system_notification(title, "", body);
            }
        }
    }

    /// `O(1)` 读取指定窗格的统一 Agent 快照（调用前应先执行 [`Self::sync_agent_snapshots`]）。
    pub(crate) fn pane_agent_snapshot(&self, pane_id: u16) -> Option<&PaneAgentSnapshot> {
        self.tabs_state.agent_panel.cached_snapshots.get(&pane_id)
    }

    /// `O(1)` 读取指定标签的缓存元数据（调用前应先执行 [`Self::sync_agent_snapshots`]）。
    pub(crate) fn tab_header_meta(&self, tab_id: u16) -> Option<&TabHeaderMeta> {
        self.tabs_state.agent_panel.cached_tab_headers.get(&tab_id)
    }

    /// 返回已缓存的 Agent 面板窗格列表，仅在快照或视图键变化时重建排序。
    pub(crate) fn ensure_agent_panel_entries(&mut self) -> &[AgentPanelEntry] {
        self.sync_agent_snapshots();
        let key = (
            self.tabs_state.active,
            self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id),
            self.tabs_state.agent_panel.pending_payload.is_some(),
            locale(),
        );
        if self.tabs_state.agent_panel.cache_dirty || self.tabs_state.agent_panel.cached_key != key {
            self.tabs_state.agent_panel.cached_entries = self.agent_panel_entries();
            self.tabs_state.agent_panel.cached_key = key;
            self.tabs_state.agent_panel.cache_dirty = false;
        }
        &self.tabs_state.agent_panel.cached_entries
    }

    /// 构建左侧边栏条目列表（完全从已同步的 `cached_snapshots` 派生，不再重复扫描终端行）：
    /// - 普通浏览模式：仅展示正在运行 Agent 的窗格并按窗格平铺（同标签多个 Agent 分别呈现）；
    /// - 「选择目标发送」模式：优先展示非当前活动且运行中的 Agent 窗格（无 Agent 时回退到全部窗格）。
    pub(crate) fn agent_panel_entries(&self) -> Vec<AgentPanelEntry> {
        let picking_target = self.tabs_state.agent_panel.pending_payload.is_some();
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs_state.tabs.iter().enumerate() {
            let active_pane_id = tab.id;
            for pane in tab.split_order() {
                let snap = self.tabs_state.agent_panel.cached_snapshots.get(&pane.id);
                let has_agent = snap.is_some_and(|s| s.agent_name.is_some());
                if !picking_target && !has_agent {
                    continue;
                }
                let is_active = tab_idx == self.tabs_state.active && pane.id == active_pane_id;
                out.push(self.build_panel_entry(tab_idx, pane, is_active, snap));
            }
        }
        if picking_target {
            let active_id = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id);
            let agents_only: Vec<AgentPanelEntry> = out
                .iter()
                .filter(|e| !e.ended && e.has_agent && Some(e.pane_id) != active_id)
                .cloned()
                .collect();
            if !agents_only.is_empty() {
                out = agents_only;
            }
            out.sort_by(|a, b| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| a.ended.cmp(&b.ended))
                    .then_with(|| a.tab_idx.cmp(&b.tab_idx))
                    .then_with(|| a.pane_id.cmp(&b.pane_id))
            });
        }
        out
    }

    fn build_panel_entry(
        &self,
        tab_idx: usize,
        pane: &TermTab,
        is_active: bool,
        snap: Option<&PaneAgentSnapshot>,
    ) -> AgentPanelEntry {
        let ended = pane.ended.is_some();
        let visual_state = pane_visual_state(pane, snap);
        let agent_icon = snap.and_then(snapshot_badge_icon);
        let agent = snap.and_then(|s| s.agent_name.as_deref());
        let status_kind = snap.and_then(|s| s.status_kind);
        let priority = match visual_state {
            AgentVisualState::Blocked => 5,
            AgentVisualState::Error => 4,
            AgentVisualState::Working => 3,
            AgentVisualState::DoneUnread => 2,
            AgentVisualState::Idle if agent.is_some() => 1,
            AgentVisualState::Idle | AgentVisualState::Ended => 0,
        };
        let heading = resolve_agent_pane_heading(agent, &pane.title, pane.label()).to_owned();
        let mark = if ended || agent.is_some() {
            None
        } else {
            super::ipc_ops::pane_effective_mark(pane)
        };
        AgentPanelEntry {
            pane_id: pane.id,
            tab_idx,
            is_active,
            agent_icon,
            has_agent: agent.is_some(),
            visual_state,
            progress: snap.and_then(|s| s.progress),
            status_kind,
            mark,
            heading,
            ended,
            priority,
            env_name: self.tab_session_env_name(pane),
        }
    }

    /// 展开左侧 Agent 总览边栏（可选附带待发送给目标 Agent 的载荷）。
    pub(crate) fn open_agent_panel(&mut self, pending_payload: Option<String>) {
        if self.settings.open {
            self.close_settings();
        }
        let was_open = self.tabs_state.agent_panel.open;
        let from = self.agent_sidebar_shown();
        self.tabs_state.agent_panel.open = true;
        self.tabs_state.agent_panel.hover = None;
        if !self.tabs_state.agent_panel.summaries_populated {
            self.invalidate_agent_panel_cache();
        }
        if !was_open {
            self.tabs_state.agent_panel.selected = 0;
            self.tabs_state.agent_panel.scroll = 0.0;
            self.tabs_state.agent_panel.motion = self
                .animations_enabled()
                .then(|| (from, Instant::now()));
        }
        if let Some(payload) = pending_payload {
            self.tabs_state.agent_panel.auto_opened_for_pick = !was_open;
            self.tabs_state.agent_panel.pending_payload = Some(payload);
            self.tabs_state.agent_panel.selected = 0;
            self.set_focus(Focus::AgentPanel);
            self.reset_blink();
        }
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.update_cursor_icon();
        self.request_redraw();
    }

    /// 收起左侧 Agent 总览边栏。
    pub(crate) fn close_agent_panel(&mut self) {
        if !self.tabs_state.agent_panel.open {
            return;
        }
        let from = self.agent_sidebar_shown();
        self.tabs_state.agent_panel.open = false;
        self.tabs_state.agent_panel.auto_opened_for_pick = false;
        self.tabs_state.agent_panel.hover = None;
        self.tabs_state.agent_panel.pending_payload = None;
        self.tabs_state.agent_panel.motion = self
            .animations_enabled()
            .then(|| (from, Instant::now()));
        self.settle_focus();
        self.restore_inline_agent_for_active_pane();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.update_cursor_icon();
        self.request_redraw();
    }

    /// 切换左侧 Agent 总览边栏开关（`⇧⌘A`）。
    pub(crate) fn toggle_agent_panel(&mut self) {
        if self.tabs_state.agent_panel.open {
            self.close_agent_panel();
        } else {
            self.open_agent_panel(None);
        }
    }

    /// 收起多窗格小网格浮层；`fade = true` 时按 Winc 节奏原地淡出，`false` 时立即清除（如滚轮滚动）。
    pub(crate) fn dismiss_popover(&mut self, fade: bool) {
        let prev = self.tabs_state.agent_panel.popover_anchor.take();
        self.tabs_state.agent_panel.popover_entered = None;
        if fade
            && self.animations_enabled()
            && let Some((tab_idx, rect)) = prev
            && let Some(tab) = self.tabs_state.tabs.get(tab_idx)
        {
            self.tabs_state.agent_panel.popover_leaving = Some((tab.id, rect, Instant::now()));
        } else if !fade {
            self.tabs_state.agent_panel.popover_leaving = None;
        }
        if matches!(
            self.tabs_state.agent_panel.hover,
            Some(
                AgentPanelHit::Popover(_)
                    | AgentPanelHit::PaneCell(_)
                    | AgentPanelHit::PaneCellApprove(_)
            )
        ) {
            self.tabs_state.agent_panel.hover = None;
        }
    }

    /// 在边栏中点击或回车聚焦指定窗格（不关闭边栏，且保持键盘焦点在终端）。
    pub(crate) fn jump_to_pane(&mut self, pane_id: u16) {
        let _ = self.ipc_focus_pane(pane_id);
        self.mark_pane_seen(pane_id);
        self.set_focus(Focus::Terminal);
        self.request_redraw();
    }

    /// 取消「选择目标 Agent 发送」模式；若边栏是为此临时展开的则自动收起。
    pub(crate) fn cancel_agent_pick(&mut self) {
        self.tabs_state.agent_panel.pending_payload = None;
        if self.tabs_state.agent_panel.auto_opened_for_pick {
            self.close_agent_panel();
        } else {
            self.set_focus(Focus::Terminal);
            self.request_redraw();
        }
    }

    /// 判断指定窗格的一键批准按钮是否仍处于刚点击后的防重冷却期内。
    pub(crate) fn is_approve_cooling_down(&self, pane_id: u16) -> bool {
        self.runtime_caches.approve_cooldowns
            .get(&pane_id)
            .is_some_and(|&until| Instant::now() < until)
    }

    /// 在面板内向指定窗格发送快捷回复文本（追加回车，人工操作不受外部写入锁限制）。
    pub(crate) fn send_quick_reply(&mut self, pane_id: u16, text: &str) {
        if self.is_approve_cooling_down(pane_id) {
            return;
        }
        if self
            .pane_by_id(pane_id)
            .is_none_or(|pane| pane.ended.is_some())
        {
            return;
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(b'\r');
        self.send_bytes_to_pane(pane_id, bytes);
        self.runtime_caches.approve_cooldowns
            .insert(pane_id, Instant::now() + Duration::from_millis(900));
        self.request_redraw();
    }

    /// 将格式化载荷通过括号粘贴注入到指定目标 Agent 窗格，并聚焦该窗格。
    pub(crate) fn send_payload_to_pane(&mut self, target_pane: u16, payload: &str) {
        let Some(modes) = self
            .pane_by_id(target_pane)
            .filter(|p| p.ended.is_none())
            .map(|p| p.modes)
        else {
            self.show_notice_level(
                NoticeLevel::Warning,
                crate::i18n::tr_fmt!("目标窗格 {target_pane} 不可用或已退出", "Target pane {target_pane} is unavailable or exited"),
            );
            return;
        };
        let mut bytes = Vec::new();
        input::paste(payload, modes, &mut bytes);
        if !bytes.is_empty() {
            self.send_bytes_to_pane(target_pane, bytes);
            self.tabs_state.pane_ui.external_writes.insert(target_pane, Instant::now());
        }
        self.tabs_state.agent_panel.pending_payload = None;
        if self.tabs_state.agent_panel.auto_opened_for_pick {
            self.close_agent_panel();
        } else {
            self.set_focus(Focus::Terminal);
        }
        let _ = self.ipc_focus_pane(target_pane);
        self.request_redraw();
    }

    /// 列出当前窗口内可作为发送目标的运行中 Agent 窗格（排除当前来源窗格）。
    pub(crate) fn agent_target_panes(&self, exclude_pane: u16) -> Vec<(u16, String)> {
        let mut out = Vec::new();
        for tab in &self.tabs_state.tabs {
            for pane in tab.split_order() {
                if pane.id == exclude_pane || pane.ended.is_some() {
                    continue;
                }
                if let Some((_, agent)) =
                    ipc_ops::pane_agent_info_with_custom(pane, &self.prefs_state.prefs.custom_agents)
                {
                    let tag = self
                        .tabs_state.pane_ui.pane_tags
                        .get(&pane.id)
                        .map(|t| format!(" #{t}"))
                        .unwrap_or_default();
                    out.push((
                        pane.id,
                        if is_en() {
                            format!("{agent} · Pane {}{tag}", pane.id)
                        } else {
                            format!("{agent} · 窗格 {}{tag}", pane.id)
                        },
                    ));
                }
            }
        }
        out
    }

    /// 路由载荷到目标 Agent 窗格：单个目标直接注入；多个目标打开总览边栏选择；无目标弹出提示。
    fn route_payload_to_agent(&mut self, source_pane: u16, payload: String) {
        let targets = self.agent_target_panes(source_pane);
        match targets.as_slice() {
            [] => {
                self.show_notice_level(
                    NoticeLevel::Info,
                    tr("未检测到其他运行中的 Agent 窗格", "No other running Agent pane found")
                        .to_owned(),
                );
            }
            [(only_id, _)] => {
                self.send_payload_to_pane(*only_id, &payload);
            }
            _ => {
                self.open_agent_panel(Some(payload));
            }
        }
    }

    /// 快捷键 `⇧⌘E`：优先发送当前选区给 Agent，无选区时发送最近一条失败（或已完成）命令块。
    pub(crate) fn send_to_agent_auto(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if self.has_selection_for(tab) {
            self.send_selection_to_agent();
            return;
        }
        let block_id = tab
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some_and(|c| c != 0))
            .or_else(|| tab.blocks.iter().rev().find(|b| b.exit.is_some()))
            .or_else(|| tab.blocks.iter().rev().find(|b| b.output.is_some()))
            .map(|b| b.id);
        if let Some(id) = block_id {
            self.send_block_to_agent(id);
        } else {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("当前窗格没有选区或可发送的命令输出", "No selection or command output to send in this pane").to_owned(),
            );
        }
    }

    /// 将当前活动窗格的选中文本格式化并发送给 Agent 窗格。
    pub(crate) fn send_selection_to_agent(&mut self) {
        let Some((source_id, cwd, text)) = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
            let text = self.selected_text_for(tab, true).ok().flatten()?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let cwd = String::from_utf8_lossy(&tab.cwd).into_owned();
            Some((tab.id, cwd, trimmed.to_owned()))
        }) else {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("当前没有选中的终端文本", "No terminal text selected").to_owned(),
            );
            return;
        };
        let payload = if cwd.is_empty() {
            crate::i18n::tr_fmt!("以下来自终端窗格：\n```\n{text}\n```\n", "From terminal pane:\n```\n{text}\n```\n")
        } else {
            crate::i18n::tr_fmt!("以下来自终端窗格（目录：{cwd}）：\n```\n{text}\n```\n", "From terminal pane (cwd: {cwd}):\n```\n{text}\n```\n")
        };
        self.route_payload_to_agent(source_id, payload);
    }

    /// 将指定 OSC 133 命令块（cwd + 命令 + 退出码 + 去 ANSI 输出）格式化并发送给 Agent 窗格。
    pub(crate) fn send_block_to_agent(&mut self, block_id: u32) {
        const MAX_LINES: usize = 120;
        let Some((source_id, payload)) = self.tabs_state.tabs.get(self.tabs_state.active).and_then(|tab| {
            let block = tab.blocks.iter().find(|b| b.id == block_id)?;
            let cmd = if !block.text.trim().is_empty() {
                block.text.trim().to_owned()
            } else {
                tab.line(block.command)
                    .map(|l| winc_pty::strip_ansi(l.trimmed()).into_owned())
                    .unwrap_or_default()
            };
            let cwd = if !block.cwd.is_empty() {
                String::from_utf8_lossy(&block.cwd).into_owned()
            } else {
                String::from_utf8_lossy(&tab.cwd).into_owned()
            };
            let screen_end = tab.history.1 + tab.rows.len() as u64;
            let out_start = block.output.unwrap_or(block.command);
            let out_end = block.end.unwrap_or(screen_end).min(screen_end);
            let start = out_end
                .saturating_sub(MAX_LINES as u64)
                .max(out_start)
                .max(tab.history.0);
            let mut lines = Vec::new();
            for l in start..out_end {
                if let Some(line) = tab.line(l) {
                    lines.push(winc_pty::strip_ansi(line.trimmed()).into_owned());
                }
            }
            while lines.last().is_some_and(|s| s.is_empty()) {
                lines.pop();
            }
            let output = lines.join("\n");
            let header = match block.exit {
                Some(code) if code != 0 => {
                    crate::i18n::tr_fmt!("命令执行失败（退出码 {code}，目录：{cwd}）：", "Command failed (exit code {code}, cwd: {cwd}):")
                }
                _ => crate::i18n::tr_fmt!("命令输出（目录：{cwd}）：", "Command output (cwd: {cwd}):"),
            };
            let mut text = format!("{header}\n$ {cmd}\n");
            if !output.is_empty() {
                text.push_str("```\n");
                text.push_str(&output);
                text.push_str("\n```\n");
            }
            if block.exit.is_some_and(|c| c != 0) {
                text.push_str(tr("请帮我排查原因并给出修复方案。", "Please help diagnose the issue and suggest a fix."));
            }
            Some((tab.id, text))
        }) else {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("未找到可发送的命令块内容", "No command block content found to send").to_owned(),
            );
            return;
        };
        self.route_payload_to_agent(source_id, payload);
    }

    /// 处理焦点位于 Agent 面板（选目标模式）时的键盘导航事件。
    pub(super) fn on_key_agent_panel(&mut self, event: &KeyEvent) {
        let count = self.ensure_agent_panel_entries().len();
        if count > 0 && self.tabs_state.agent_panel.selected >= count {
            self.tabs_state.agent_panel.selected = count - 1;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if self.tabs_state.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else {
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if count > 0 {
                    self.tabs_state.agent_panel.selected = if self.tabs_state.agent_panel.selected == 0 {
                        count - 1
                    } else {
                        self.tabs_state.agent_panel.selected - 1
                    };
                    self.scroll_agent_panel_selected_into_view();
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if count > 0 {
                    self.tabs_state.agent_panel.selected = (self.tabs_state.agent_panel.selected + 1) % count;
                    self.scroll_agent_panel_selected_into_view();
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::Enter) => {
                let selected = self.tabs_state.agent_panel.selected;
                let Some(pane_id) = self
                    .ensure_agent_panel_entries()
                    .get(selected)
                    .map(|e| e.pane_id)
                else {
                    return;
                };
                if let Some(payload) = self.tabs_state.agent_panel.pending_payload.clone() {
                    self.send_payload_to_pane(pane_id, &payload);
                } else {
                    self.jump_to_pane(pane_id);
                }
            }
            _ => {}
        }
    }

    fn scroll_agent_panel_selected_into_view(&mut self) {
        let row_step = AGENT_PANEL_ROW_H + AGENT_PANEL_ROW_GAP;
        let top = self.tabs_state.agent_panel.selected as f32 * row_step;
        let bottom = top + AGENT_PANEL_ROW_H;
        let vh = self.tabs_state.agent_panel.list_height;
        if vh <= 0.0 {
            return;
        }
        if top < self.tabs_state.agent_panel.scroll {
            self.tabs_state.agent_panel.scroll = top.clamp(0.0, self.tabs_state.agent_panel.max_scroll);
        } else if bottom > self.tabs_state.agent_panel.scroll + vh {
            self.tabs_state.agent_panel.scroll = (bottom - vh).clamp(0.0, self.tabs_state.agent_panel.max_scroll);
        }
    }
}

/// 统一处理 `Idle` / `None` 的未读完成态跃迁：
/// - 刚从 `Working` 结束且窗格不在视野内时跃迁为 `DoneUnread`（首次置 `became_done_unread = true`）；
/// - 处于未读完成态且窗格切入视野时立即熄灭为 `Idle`。
fn resolve_idle_unread(
    tracker: &mut PaneStatusTracker,
    just_finished: bool,
    is_viewed: bool,
) -> VisualTransition {
    if just_finished {
        if !is_viewed {
            let newly_done = !tracker.unread_done;
            tracker.unread_done = true;
            return VisualTransition {
                visual_state: AgentVisualState::DoneUnread,
                raw_state: Some(StatusState::Done),
                became_done_unread: newly_done,
            };
        }
        tracker.unread_done = false;
        return VisualTransition {
            visual_state: AgentVisualState::Idle,
            raw_state: Some(StatusState::Idle),
            became_done_unread: false,
        };
    }
    if tracker.unread_done {
        if is_viewed {
            tracker.unread_done = false;
        } else {
            return VisualTransition {
                visual_state: AgentVisualState::DoneUnread,
                raw_state: Some(StatusState::Done),
                became_done_unread: false,
            };
        }
    }
    VisualTransition {
        visual_state: AgentVisualState::Idle,
        raw_state: Some(StatusState::Idle),
        became_done_unread: false,
    }
}

/// 根据窗格退出状态、原生状态（OSC 7501 / OSC 9;4 或 `?` 快捷指令运行态）、已读标志与视野状态，
/// 推进单窗格视觉状态机并返回统一 `AgentVisualState`。
pub(crate) fn resolve_pane_visual_state(
    ended: bool,
    raw_state: Option<StatusState>,
    status_seen: bool,
    is_viewed: bool,
    tracker: &mut PaneStatusTracker,
) -> VisualTransition {
    if ended {
        tracker.last_state = None;
        tracker.unread_done = false;
        return VisualTransition {
            visual_state: AgentVisualState::Ended,
            raw_state: None,
            became_done_unread: false,
        };
    }

    let prev_state = tracker.last_state;
    tracker.last_state = raw_state;

    match raw_state {
        Some(StatusState::Working) => {
            tracker.unread_done = false;
            VisualTransition {
                visual_state: AgentVisualState::Working,
                raw_state: Some(StatusState::Working),
                became_done_unread: false,
            }
        }
        Some(StatusState::Blocked) => {
            tracker.unread_done = false;
            VisualTransition {
                visual_state: AgentVisualState::Blocked,
                raw_state: Some(StatusState::Blocked),
                became_done_unread: false,
            }
        }
        Some(StatusState::Error) => {
            tracker.unread_done = false;
            VisualTransition {
                visual_state: if status_seen {
                    AgentVisualState::Idle
                } else {
                    AgentVisualState::Error
                },
                raw_state: Some(StatusState::Error),
                became_done_unread: false,
            }
        }
        Some(StatusState::Done) => {
            tracker.unread_done = false;
            VisualTransition {
                visual_state: if status_seen {
                    AgentVisualState::Idle
                } else {
                    AgentVisualState::DoneUnread
                },
                raw_state: Some(StatusState::Done),
                became_done_unread: false,
            }
        }
        Some(StatusState::Idle) | None => {
            resolve_idle_unread(tracker, prev_state == Some(StatusState::Working), is_viewed)
        }
    }
}

/// 从一组窗格快照聚合最高紧急度的状态（`Blocked > Error > Working > DoneUnread`）。
#[cfg(test)]
pub(crate) fn aggregate_attention_level<'a>(
    snapshots: impl IntoIterator<Item = &'a PaneAgentSnapshot>,
) -> Option<AgentVisualState> {
    snapshots
        .into_iter()
        .map(|s| s.visual_state)
        .filter(|s| s.is_attention())
        .max_by_key(|s| s.priority())
}

/// 判断一组窗格快照中是否存在需要驱动动画的窗格（`Working` 或 `Blocked`）。
/// 即使同时存在优先级更高的静态 `Error` 窗格，只要仍有运行/等待中的窗格，动画仍需继续调度。
pub(crate) fn has_animated_snapshot<'a>(
    snapshots: impl IntoIterator<Item = &'a PaneAgentSnapshot>,
) -> bool {
    snapshots.into_iter().any(|s| s.visual_state.is_animated())
}

/// 只有实际绘制的徽标/领先状态点决定该可见标签是否需要动画帧。
fn header_meta_has_animated_badge(meta: &TabHeaderMeta) -> bool {
    meta.agent_badges.iter().any(|badge| badge.visual_state.is_animated())
        || (meta.agent_badges.is_empty()
            && meta.visual_state.is_some_and(AgentVisualState::is_animated))
}

/// 从单个标签下各窗格的统一快照聚合 `TabHeaderMeta`（代表图标与视觉状态）。
fn aggregate_tab_header_meta(
    tab: &TermTab,
    snapshots: &HashMap<u16, PaneAgentSnapshot>,
) -> TabHeaderMeta {
    let panes: Vec<(usize, u16, bool)> = tab
        .split_order()
        .into_iter()
        .enumerate()
        .map(|(idx, p)| (idx, p.id, p.id == tab.id))
        .collect();
    aggregate_tab_header_from_panes(&panes, snapshots)
}

pub(crate) fn aggregate_tab_header_from_panes(
    panes: &[(usize, u16, bool)],
    snapshots: &HashMap<u16, PaneAgentSnapshot>,
) -> TabHeaderMeta {
    let mut ranked_badges: Vec<((u8, bool, usize), TabAgentBadge)> = Vec::new();
    let mut best_state: Option<AgentVisualState> = None;

    for &(idx, pane_id, is_active_pane) in panes {
        let Some(snap) = snapshots.get(&pane_id) else {
            continue;
        };
        if let Some(icon) = snapshot_badge_icon(snap) {
            ranked_badges.push((
                (snap.visual_state.priority(), is_active_pane, usize::MAX - idx),
                TabAgentBadge {
                    icon,
                    visual_state: snap.visual_state,
                },
            ));
        }
        if snap.visual_state.is_attention()
            && best_state.is_none_or(|cur| snap.visual_state.priority() > cur.priority())
        {
            best_state = Some(snap.visual_state);
        }
    }

    ranked_badges.sort_by_key(|a| std::cmp::Reverse(a.0));
    let agent_badges = ranked_badges
        .into_iter()
        .take(MAX_TAB_AGENT_BADGES)
        .map(|(_, badge)| badge)
        .collect();

    TabHeaderMeta {
        agent_badges,
        visual_state: best_state,
    }
}

#[cfg(test)]
mod tests;
