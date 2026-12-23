//! Agent 状态总览左侧边栏（参考 Winc 左侧边栏交互）：
//! 支持折叠/展开、平滑滑动、拖拽调宽、按紧急度排序、一键批准与防外部写入锁定。

use crate::app::terminal::TabMark;
use crate::i18n::{is_en, locale, tr};
use super::*;

/// 左侧 Agent 总览边栏默认宽度（逻辑像素）。
pub(crate) const DEFAULT_SIDEBAR_WIDTH: f32 = 260.0;
/// 左侧 Agent 总览边栏展开/收起滑动动画时长。
pub(crate) const SIDEBAR_ANIM: Duration = Duration::from_millis(160);
/// 浮层（Toast 与窗格小网格）滑入淡入动画时长（对齐 Winc `POPUP_IN`）。
pub(crate) const POPUP_IN: Duration = Duration::from_millis(150);
/// 浮层原地淡出动画时长（对齐 Winc `POPUP_OUT`）。
pub(crate) const POPUP_OUT: Duration = Duration::from_millis(110);
/// 启发式 `Working -> Idle` 防闪烁滞回时长（超过此静默窗口才跃迁为 `DoneUnread`/`Idle`）。
pub(crate) const HEURISTIC_HYSTERESIS: Duration = Duration::from_millis(1500);
/// 人工回车提交后对启发式 `Blocked` 误判的短暂抑制窗口。
pub(crate) const MANUAL_SUBMIT_BLOCKED_SUPPRESS: Duration = Duration::from_millis(1200);
/// Agent 状态图标动画（`Working` 旋转环 / `Blocked` 呼吸波纹）聚焦节流帧间隔（~20fps，兼顾流畅与低 CPU）。
pub(crate) const AGENT_STATUS_ANIM_INTERVAL: Duration = Duration::from_millis(50);
/// Agent 状态图标动画失焦节流帧间隔（~10fps，后台可见窗口省电降温）。
pub(crate) const AGENT_STATUS_ANIM_INTERVAL_UNFOCUSED: Duration = Duration::from_millis(100);

/// 根据窗口聚焦状态返回 Agent 状态动画节流帧间隔（聚焦 50ms / 20 FPS，失焦 100ms / 10 FPS）。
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

/// 统一的 Agent 状态副标题配色（供 Agent 面板行与多窗格浮窗格子共用）。
pub(crate) fn agent_state_text_color(
    p: &crate::theme::Palette,
    state: AgentVisualState,
) -> cpui_render::Color {
    match state {
        AgentVisualState::Blocked => p.warning,
        AgentVisualState::Error => p.error,
        AgentVisualState::Working => p.accent,
        AgentVisualState::DoneUnread => p.git_added,
        AgentVisualState::Idle => p.text_muted,
        AgentVisualState::Ended => p.text_dim,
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
    pub inferred: bool,
    pub approve_enter_only: bool,
    pub summary: String,
}

/// 按 `pane_id` 维护的启发式滞回与抑制状态机。
#[derive(Debug, Clone, Default)]
pub(crate) struct HeuristicPaneState {
    pub last_state: Option<StatusState>,
    pub last_working_at: Option<Instant>,
    /// 仅当处于 `Working -> Idle` 1.5s 滞回窗口内时记录一次性精准唤醒时刻（零轮询）。
    pub hysteresis_until: Option<Instant>,
    pub inferred_done_unread: bool,
    pub suppressed_blocked_until: Option<Instant>,
}

/// 启发式视觉状态机单步推进结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisualTransition {
    pub visual_state: AgentVisualState,
    pub raw_state: Option<StatusState>,
    /// 本步是否首次由启发式 `Working` 跃迁为未读完成（用于去重触发一次通知）。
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
    /// 切换指定窗格的锁定保护状态（与窗格内锁定按钮一致）。
    LockPane(u16),
    /// 浮动窗格小网格中的单个窗格格子（点击直接定位到该窗格）。
    PaneCell(u16),
    /// 浮动窗格小网格内格子右下角的一键批准按钮（直接发送 `y`/回车）。
    PaneCellApprove(u16),
    /// 浮动窗格小网格面板本体或过渡桥（保持浮层展开并阻止点击穿透）。
    Popover(usize),
    /// 边栏空白主体（阻止点击穿透到终端）。
    Sidebar,
}

/// 总览边栏中展示的单条快照（普通模式与选目标模式均按窗格平铺）。
#[derive(Debug, Clone)]
pub(crate) struct AgentPanelEntry {
    pub pane_id: u16,
    pub tab_idx: usize,
    pub is_active: bool,
    pub agent_kind: Option<crate::agent::AgentKind>,
    pub has_agent: bool,
    pub visual_state: AgentVisualState,
    pub progress: Option<u8>,
    pub status_kind: Option<StatusKind>,
    pub approve_enter_only: bool,
    pub locked: bool,
    /// 仅当 `visual_state == Idle` 时回退显示的命令块状态小点。
    pub mark: Option<TabMark>,
    /// 预格式化的第一行标题（随缓存复用，避免每帧 `format!` / `clone`）。
    pub heading: String,
    /// 预格式化的第二行副标题（状态 + 摘要/目录，随缓存复用）。
    pub subtitle: String,
    pub ended: bool,
    pub priority: u8,
}

/// 顶栏单个标签中展示的单个 Agent 窗格徽标（图标 + 该窗格自身视觉状态与可选进度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TabAgentBadge {
    pub kind: crate::agent::AgentKind,
    pub visual_state: AgentVisualState,
    pub progress: Option<u8>,
}

/// 顶栏单个标签最多并排展示的 Agent 徽标数（按状态优先级与当前聚焦窗格排序）。
pub(crate) const MAX_TAB_AGENT_BADGES: usize = 3;

/// 顶栏单个标签的缓存元数据（各 Agent 窗格徽标、统一聚合视觉状态与进度），由单窗格快照派生。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TabHeaderMeta {
    pub agent_badges: Vec<TabAgentBadge>,
    pub visual_state: Option<AgentVisualState>,
    pub progress: Option<u8>,
    pub progress_state: Option<AgentVisualState>,
}

/// Agent 状态总览左侧边栏状态。
pub(crate) struct AgentPanelUi {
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
    cached_snapshots: HashMap<u16, PaneAgentSnapshot>,
    /// `sync_agent_snapshots` 复用的存活窗格 ID 临时缓冲，避免每 150ms 重建 `HashSet`。
    scratch_live_ids: Vec<u16>,
    /// `sync_agent_snapshots` 复用的存活标签 ID 临时缓冲，避免每 150ms 重建 `HashMap`。
    scratch_tab_ids: Vec<u16>,
    /// 按 `pane_id` 索引的启发式滞回与人工提交抑制状态。
    heuristic_states: HashMap<u16, HeuristicPaneState>,
    /// 缓存的顶栏各标签 Agent 图标与聚合视觉状态（按 `tab.id` 索引，由快照聚合）。
    cached_tab_headers: HashMap<u16, TabHeaderMeta>,
    /// 状态指示动画的连续相位基准时刻。
    anim_epoch: Instant,
}

impl Default for AgentPanelUi {
    fn default() -> Self {
        Self {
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
            heuristic_states: HashMap::new(),
            cached_tab_headers: HashMap::new(),
            anim_epoch: Instant::now(),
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
        self.agent_panel.snapshots_dirty = true;
        self.agent_panel.cache_dirty = true;
    }

    /// 标记指定窗格为已读：同步设置 `tab.status_seen = true`、清除启发式 `inferred_done_unread`，
    /// 并使 Agent 快照缓存失效，保证标签与面板红/绿未读点即时熄灭。
    pub(crate) fn mark_pane_seen(&mut self, pane_id: u16) {
        let mut changed = false;
        if let Some(pane) = self.pane_by_id_mut(pane_id) {
            if !pane.status_seen || pane.mark().is_some() {
                changed = true;
            }
            pane.mark_seen();
        }
        if let Some(st) = self.agent_panel.heuristic_states.get_mut(&pane_id)
            && st.inferred_done_unread
        {
            st.inferred_done_unread = false;
            changed = true;
        }
        if changed {
            self.invalidate_agent_panel_cache();
        }
    }

    /// 记录用户向窗格主动发送输入（键盘/粘贴/快捷回复）：
    /// 仅在存在未读态或处于启发式 `Blocked` 回车提交时才修改状态并失效缓存，
    /// 避免普通打字每字符触发全窗格重扫，也不在普通 Shell 回车时挂无效的 1.2s 定时器。
    pub(crate) fn note_manual_pane_input(&mut self, pane_id: u16, submitted: bool) {
        let mut changed = false;
        let has_native_status = if let Some(pane) = self.pane_by_id_mut(pane_id) {
            if !pane.status_seen || pane.mark().is_some() {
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
            pane.status.is_some()
        } else {
            return;
        };

        let is_heuristic_blocked = !has_native_status
            && (self
                .agent_panel
                .cached_snapshots
                .get(&pane_id)
                .is_some_and(|s| s.inferred && s.visual_state == AgentVisualState::Blocked)
                || self
                    .agent_panel
                    .heuristic_states
                    .get(&pane_id)
                    .is_some_and(|st| st.last_state == Some(StatusState::Blocked)));

        if let Some(tracker) = self.agent_panel.heuristic_states.get_mut(&pane_id)
            && tracker.inferred_done_unread
        {
            tracker.inferred_done_unread = false;
            changed = true;
        }

        if submitted && is_heuristic_blocked {
            let tracker = self
                .agent_panel
                .heuristic_states
                .entry(pane_id)
                .or_default();
            tracker.suppressed_blocked_until =
                Some(Instant::now() + MANUAL_SUBMIT_BLOCKED_SUPPRESS);
            changed = true;
        }

        if changed {
            self.invalidate_agent_panel_cache();
        }
    }

    /// 是否存在需要驱动小图标动画的 Agent 状态（仅 `Working` 与 `Blocked` 动效，其余零空转）。
    pub(crate) fn has_animated_agent_status(&self) -> bool {
        has_animated_snapshot(self.agent_panel.cached_snapshots.values())
    }

    /// 当前帧里是否真的能看到带动画的 Agent 图标；不可见的后台标签不驱动整窗重绘。
    pub(crate) fn has_visible_animated_agent_status(&self) -> bool {
        if self.is_settings_window || self.settings.open {
            return false;
        }
        if self.agent_panel.open
            || self.agent_panel.popover_anchor.is_some()
            || self.agent_panel.popover_leaving.is_some()
        {
            return self.has_animated_agent_status();
        }
        self.header_hits.iter().any(|(_, hit)| {
            let HeaderHit::Tab(i) = hit else {
                return false;
            };
            self.tabs
                .get(*i)
                .and_then(|tab| self.tab_header_meta(tab.id))
                .is_some_and(header_meta_has_animated_badge)
        })
    }

    /// 返回当前 Agent 状态图标动画的连续相位（秒）。
    pub(crate) fn agent_status_anim_phase(&self) -> f32 {
        self.agent_panel.anim_epoch.elapsed().as_secs_f32()
    }

    /// 返回启发式滞回或人工提交抑制队列中最早的一次性精准唤醒时刻（零轮询）。
    pub(crate) fn next_heuristic_wake(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for st in self.agent_panel.heuristic_states.values() {
            for t in [st.hysteresis_until, st.suppressed_blocked_until]
                .into_iter()
                .flatten()
            {
                earliest = Some(earliest.map_or(t, |cur| cur.min(t)));
            }
        }
        earliest
    }

    /// 当前是否有需要展示窗格摘要的界面（侧边栏或顶部多窗格浮窗）。
    fn needs_agent_summary(&self) -> bool {
        self.agent_panel.open
            || self.agent_panel.popover_anchor.is_some()
            || self.agent_panel.popover_leaving.is_some()
    }

    /// 一次遍历原地刷新全部窗格的 `PaneAgentSnapshot`，并派生更新：
    /// 1) 顶栏各标签 `TabHeaderMeta`；
    /// 2) 顶栏边栏按钮角标 `cached_attention`；
    /// 3) 清理已关闭窗格的 `HeuristicPaneState`；
    /// 4) 对首次启发式 `Working -> DoneUnread` 的后台窗格去重触发一次提示音/系统通知。
    pub(crate) fn sync_agent_snapshots(&mut self) -> SnapshotSyncOutcome {
        let need_summary = self.needs_agent_summary();
        if !self.agent_panel.snapshots_dirty
            && (!need_summary || self.agent_panel.summaries_populated)
        {
            return SnapshotSyncOutcome::default();
        }
        let now = Instant::now();
        let mut live_ids = std::mem::take(&mut self.agent_panel.scratch_live_ids);
        live_ids.clear();
        let mut panel_changed = false;
        let mut newly_done_notifies: Vec<(Option<String>, String)> = Vec::new();

        for tab in &self.tabs {
            for pane in tab.split_order() {
                live_ids.push(pane.id);
                let is_viewed = self.is_pane_viewed(pane.id);
                let eff = effective_status(pane);
                let raw_tuple = eff.as_ref().map(|(s, inferred)| (s.state, *inferred));
                let tracker = self
                    .agent_panel
                    .heuristic_states
                    .entry(pane.id)
                    .or_default();
                let transition = resolve_pane_visual_state(
                    pane.ended.is_some(),
                    raw_tuple,
                    pane.status_seen,
                    is_viewed,
                    now,
                    tracker,
                );
                let (agent_kind, agent_name) = match ipc_ops::pane_agent_info(pane) {
                    Some((kind, name)) => (kind, Some(name.to_owned())),
                    None => (None, None),
                };
                if transition.became_done_unread {
                    newly_done_notifies.push((agent_name.clone(), pane.label().to_owned()));
                }
                let status_ref = eff.as_ref().map(|(s, _)| s);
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
                let inferred = eff.as_ref().is_some_and(|(_, inf)| *inf);
                let approve_enter_only = transition.visual_state == AgentVisualState::Blocked
                    && matches!(status_kind, None | Some(StatusKind::Permission))
                    && ipc_ops::heuristic_press_enter_only(pane);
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
                    inferred,
                    approve_enter_only,
                    summary,
                };
                if upsert_snapshot_in_place(&mut self.agent_panel.cached_snapshots, snap) {
                    panel_changed = true;
                }
            }
        }

        if retain_live_snapshots(&mut self.agent_panel.cached_snapshots, &live_ids) {
            panel_changed = true;
        }
        self.agent_panel
            .heuristic_states
            .retain(|id, _| live_ids.contains(id));
        self.agent_panel.scratch_live_ids = live_ids;

        let mut tab_ids = std::mem::take(&mut self.agent_panel.scratch_tab_ids);
        let header_changed = refresh_tab_header_map_in_place(
            &mut self.agent_panel.cached_tab_headers,
            &mut tab_ids,
            self.tabs.iter().map(|tab| {
                (
                    tab.id,
                    aggregate_tab_header_meta(tab, &self.agent_panel.cached_snapshots),
                )
            }),
        );
        self.agent_panel.scratch_tab_ids = tab_ids;

        self.agent_panel.snapshots_dirty = false;
        self.agent_panel.summaries_populated = need_summary;
        if panel_changed {
            self.agent_panel.cache_dirty = true;
        }

        for (agent_name, tab_label) in newly_done_notifies {
            self.notify_inferred_done(agent_name.as_deref(), &tab_label);
        }

        SnapshotSyncOutcome {
            panel_changed,
            header_changed,
        }
    }

    /// 启发式 `Working -> DoneUnread` 跃迁时按 `prefs.agent_notify` 触发一次去重提醒。
    fn notify_inferred_done(&mut self, agent_name: Option<&str>, tab_label: &str) {
        if !self.focused {
            self.request_attention();
        }
        #[cfg(target_os = "macos")]
        match self.prefs.agent_notify {
            settings::AgentNotifyMode::Off => {}
            settings::AgentNotifyMode::Sound => {
                crate::macos::play_notification_sound(&self.prefs.agent_notify_sound);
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
                crate::macos::post_notification(title, "", body);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (agent_name, tab_label);
    }

    /// `O(1)` 读取指定窗格的统一 Agent 快照（调用前应先执行 [`Self::sync_agent_snapshots`]）。
    pub(crate) fn pane_agent_snapshot(&self, pane_id: u16) -> Option<&PaneAgentSnapshot> {
        self.agent_panel.cached_snapshots.get(&pane_id)
    }

    /// `O(1)` 读取指定标签的缓存元数据（调用前应先执行 [`Self::sync_agent_snapshots`]）。
    pub(crate) fn tab_header_meta(&self, tab_id: u16) -> Option<&TabHeaderMeta> {
        self.agent_panel.cached_tab_headers.get(&tab_id)
    }

    /// 返回已缓存的 Agent 面板窗格列表，仅在快照或视图键变化时重建排序。
    pub(crate) fn ensure_agent_panel_entries(&mut self) -> &[AgentPanelEntry] {
        self.sync_agent_snapshots();
        let key = (
            self.active,
            self.tabs.get(self.active).map(|t| t.id),
            self.agent_panel.pending_payload.is_some(),
            locale(),
        );
        if self.agent_panel.cache_dirty || self.agent_panel.cached_key != key {
            self.agent_panel.cached_entries = self.agent_panel_entries();
            self.agent_panel.cached_key = key;
            self.agent_panel.cache_dirty = false;
        }
        &self.agent_panel.cached_entries
    }

    /// 构建左侧边栏条目列表（完全从已同步的 `cached_snapshots` 派生，不再重复扫描终端行）：
    /// - 普通浏览模式：仅展示正在运行 Agent 的窗格并按窗格平铺（同标签多个 Agent 分别呈现）；
    /// - 「选择目标发送」模式：优先展示非当前活动且运行中的 Agent 窗格（无 Agent 时回退到全部窗格）。
    pub(crate) fn agent_panel_entries(&self) -> Vec<AgentPanelEntry> {
        let picking_target = self.agent_panel.pending_payload.is_some();
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs.iter().enumerate() {
            let active_pane_id = tab.id;
            for pane in tab.split_order() {
                let snap = self.agent_panel.cached_snapshots.get(&pane.id);
                let has_agent = snap.is_some_and(|s| s.agent_name.is_some());
                if !picking_target && !has_agent {
                    continue;
                }
                let is_active = tab_idx == self.active && pane.id == active_pane_id;
                out.push(self.build_panel_entry(tab_idx, pane, is_active, snap));
            }
        }
        if picking_target {
            let active_id = self.tabs.get(self.active).map(|t| t.id);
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
        let visual_state = snap.map_or(
            if ended {
                AgentVisualState::Ended
            } else {
                AgentVisualState::Idle
            },
            |s| s.visual_state,
        );
        let agent_kind = snap.and_then(|s| s.agent_kind);
        let agent = snap.and_then(|s| s.agent_name.as_deref());
        let status_kind = snap.and_then(|s| s.status_kind);
        let approve_enter_only = snap.is_some_and(|s| s.approve_enter_only);
        let locked = self.is_pane_locked(pane.id);
        let priority = match visual_state {
            AgentVisualState::Blocked => 5,
            AgentVisualState::Error => 4,
            AgentVisualState::Working => 3,
            AgentVisualState::DoneUnread => 2,
            AgentVisualState::Idle if agent.is_some() => 1,
            AgentVisualState::Idle | AgentVisualState::Ended => 0,
        };
        let summary = snap.map_or("", |s| s.summary.as_str());
        let heading = resolve_agent_pane_heading(agent, &pane.title, pane.label()).to_owned();
        // 第二行去掉状态文字前缀（状态由左上角动态图标表达），有 Hook/OSC 7501 摘要时展示摘要，否则展示工作目录。
        let subtitle = if !summary.is_empty() {
            summary.to_owned()
        } else {
            crate::paths::shorten_home(&String::from_utf8_lossy(&pane.cwd))
        };
        let mark = if ended { None } else { pane.mark() };
        AgentPanelEntry {
            pane_id: pane.id,
            tab_idx,
            is_active,
            agent_kind,
            has_agent: agent.is_some(),
            visual_state,
            progress: snap.and_then(|s| s.progress),
            status_kind,
            approve_enter_only,
            locked,
            mark,
            heading,
            subtitle,
            ended,
            priority,
        }
    }

    /// 展开左侧 Agent 总览边栏（可选附带待发送给目标 Agent 的载荷）。
    pub(crate) fn open_agent_panel(&mut self, pending_payload: Option<String>) {
        if self.settings.open {
            self.close_settings();
        }
        let was_open = self.agent_panel.open;
        let from = self.agent_sidebar_shown();
        self.agent_panel.open = true;
        self.agent_panel.hover = None;
        if !self.agent_panel.summaries_populated {
            self.invalidate_agent_panel_cache();
        }
        if !was_open {
            self.agent_panel.selected = 0;
            self.agent_panel.scroll = 0.0;
            self.agent_panel.motion = self
                .animations_enabled()
                .then(|| (from, Instant::now()));
        }
        if let Some(payload) = pending_payload {
            self.agent_panel.auto_opened_for_pick = !was_open;
            self.agent_panel.pending_payload = Some(payload);
            self.agent_panel.selected = 0;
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
        if !self.agent_panel.open {
            return;
        }
        let from = self.agent_sidebar_shown();
        self.agent_panel.open = false;
        self.agent_panel.auto_opened_for_pick = false;
        self.agent_panel.hover = None;
        self.agent_panel.pending_payload = None;
        self.agent_panel.motion = self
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
        if self.agent_panel.open {
            self.close_agent_panel();
        } else {
            self.open_agent_panel(None);
        }
    }

    /// 收起多窗格小网格浮层；`fade = true` 时按 Winc 节奏原地淡出，`false` 时立即清除（如滚轮滚动）。
    pub(crate) fn dismiss_popover(&mut self, fade: bool) {
        let prev = self.agent_panel.popover_anchor.take();
        self.agent_panel.popover_entered = None;
        if fade
            && self.animations_enabled()
            && let Some((tab_idx, rect)) = prev
            && let Some(tab) = self.tabs.get(tab_idx)
        {
            self.agent_panel.popover_leaving = Some((tab.id, rect, Instant::now()));
        } else if !fade {
            self.agent_panel.popover_leaving = None;
        }
        if matches!(
            self.agent_panel.hover,
            Some(
                AgentPanelHit::Popover(_)
                    | AgentPanelHit::PaneCell(_)
                    | AgentPanelHit::PaneCellApprove(_)
            )
        ) {
            self.agent_panel.hover = None;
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
        self.agent_panel.pending_payload = None;
        if self.agent_panel.auto_opened_for_pick {
            self.close_agent_panel();
        } else {
            self.set_focus(Focus::Terminal);
            self.request_redraw();
        }
    }

    /// 判断指定窗格的一键批准按钮是否仍处于刚点击后的防重冷却期内。
    pub(crate) fn is_approve_cooling_down(&self, pane_id: u16) -> bool {
        self.approve_cooldowns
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
        self.approve_cooldowns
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
            self.external_writes.insert(target_pane, Instant::now());
        }
        self.agent_panel.pending_payload = None;
        if self.agent_panel.auto_opened_for_pick {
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
        for tab in &self.tabs {
            for pane in tab.split_order() {
                if pane.id == exclude_pane || pane.ended.is_some() {
                    continue;
                }
                if let Some((_, agent)) = ipc_ops::pane_agent_info(pane) {
                    let tag = self
                        .pane_tags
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
                    tr("未检测到其他运行中的 Agent 窗格：请先在另一标签或窗格启动 Claude / Antigravity / Codex 等 CLI Agent", "No other running Agent pane detected: start a CLI Agent (Claude / Antigravity / Codex) in another tab or pane first")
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
        let Some(tab) = self.tabs.get(self.active) else {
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
        let Some((source_id, cwd, text)) = self.tabs.get(self.active).and_then(|tab| {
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
        let Some((source_id, payload)) = self.tabs.get(self.active).and_then(|tab| {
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
        if count > 0 && self.agent_panel.selected >= count {
            self.agent_panel.selected = count - 1;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if self.agent_panel.pending_payload.is_some() {
                    self.cancel_agent_pick();
                } else {
                    self.set_focus(Focus::Terminal);
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if count > 0 {
                    self.agent_panel.selected = if self.agent_panel.selected == 0 {
                        count - 1
                    } else {
                        self.agent_panel.selected - 1
                    };
                    self.scroll_agent_panel_selected_into_view();
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if count > 0 {
                    self.agent_panel.selected = (self.agent_panel.selected + 1) % count;
                    self.scroll_agent_panel_selected_into_view();
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::Enter) => {
                let selected = self.agent_panel.selected;
                let Some(pane_id) = self
                    .ensure_agent_panel_entries()
                    .get(selected)
                    .map(|e| e.pane_id)
                else {
                    return;
                };
                if let Some(payload) = self.agent_panel.pending_payload.clone() {
                    self.send_payload_to_pane(pane_id, &payload);
                } else {
                    self.jump_to_pane(pane_id);
                }
            }
            _ => {}
        }
    }

    fn scroll_agent_panel_selected_into_view(&mut self) {
        const ROW_STEP: f32 = 64.0;
        const ROW_H: f32 = 60.0;
        let top = self.agent_panel.selected as f32 * ROW_STEP;
        let bottom = top + ROW_H;
        let vh = self.agent_panel.list_height;
        if vh <= 0.0 {
            return;
        }
        if top < self.agent_panel.scroll {
            self.agent_panel.scroll = top.clamp(0.0, self.agent_panel.max_scroll);
        } else if bottom > self.agent_panel.scroll + vh {
            self.agent_panel.scroll = (bottom - vh).clamp(0.0, self.agent_panel.max_scroll);
        }
    }
}

/// 统一处理 `StatusState::Idle` 的未读完成态跃迁（原生与启发式路径共用）：
/// - 刚从 `Working` 结束且窗格不在视野内时跃迁为 `DoneUnread`（首次置 `became_done_unread = true`）；
/// - 处于未读完成态且窗格切入视野时立即熄灭为 `Idle`。
fn resolve_idle_unread(
    tracker: &mut HeuristicPaneState,
    just_finished: bool,
    is_viewed: bool,
) -> VisualTransition {
    if just_finished {
        if !is_viewed {
            let newly_done = !tracker.inferred_done_unread;
            tracker.inferred_done_unread = true;
            return VisualTransition {
                visual_state: AgentVisualState::DoneUnread,
                raw_state: Some(StatusState::Done),
                became_done_unread: newly_done,
            };
        }
        tracker.inferred_done_unread = false;
        return VisualTransition {
            visual_state: AgentVisualState::Idle,
            raw_state: Some(StatusState::Idle),
            became_done_unread: false,
        };
    }
    if tracker.inferred_done_unread {
        if is_viewed {
            tracker.inferred_done_unread = false;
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

/// 根据窗格退出状态、有效状态 `(state, inferred)`、已读标志与视野状态，
/// 推进单窗格启发式滞回状态机并返回统一 `AgentVisualState`。
pub(crate) fn resolve_pane_visual_state(
    ended: bool,
    raw: Option<(StatusState, bool)>,
    status_seen: bool,
    is_viewed: bool,
    now: Instant,
    tracker: &mut HeuristicPaneState,
) -> VisualTransition {
    if ended {
        tracker.last_state = None;
        tracker.last_working_at = None;
        tracker.hysteresis_until = None;
        tracker.inferred_done_unread = false;
        tracker.suppressed_blocked_until = None;
        return VisualTransition {
            visual_state: AgentVisualState::Ended,
            raw_state: None,
            became_done_unread: false,
        };
    }

    if tracker
        .suppressed_blocked_until
        .is_some_and(|until| now >= until)
    {
        tracker.suppressed_blocked_until = None;
    }

    let Some((raw_state, inferred)) = raw else {
        tracker.last_state = None;
        tracker.last_working_at = None;
        tracker.hysteresis_until = None;
        tracker.inferred_done_unread = false;
        return VisualTransition {
            visual_state: AgentVisualState::Idle,
            raw_state: None,
            became_done_unread: false,
        };
    };

    if !inferred {
        let prev_state = tracker.last_state;
        tracker.last_state = Some(raw_state);
        tracker.hysteresis_until = None;
        if raw_state == StatusState::Working {
            // 保留最近一次原生 Working 时间：OpenCode 默认关闭 `terminal-results` 时任务结束会发送
            // `state=clear` 退回启发式 Idle，借此仍能经由滞回平滑跃迁为 `DoneUnread`。
            tracker.last_working_at = Some(now);
            tracker.inferred_done_unread = false;
            return VisualTransition {
                visual_state: AgentVisualState::Working,
                raw_state: Some(StatusState::Working),
                became_done_unread: false,
            };
        }
        tracker.last_working_at = None;
        if raw_state == StatusState::Idle {
            return resolve_idle_unread(tracker, prev_state == Some(StatusState::Working), is_viewed);
        }
        tracker.inferred_done_unread = false;
        let visual_state = match raw_state {
            StatusState::Blocked => AgentVisualState::Blocked,
            StatusState::Error => {
                if status_seen {
                    AgentVisualState::Idle
                } else {
                    AgentVisualState::Error
                }
            }
            StatusState::Done => {
                if status_seen {
                    AgentVisualState::Idle
                } else {
                    AgentVisualState::DoneUnread
                }
            }
            StatusState::Working | StatusState::Idle => unreachable!(),
        };
        return VisualTransition {
            visual_state,
            raw_state: Some(raw_state),
            became_done_unread: false,
        };
    }

    match raw_state {
        StatusState::Blocked => {
            if tracker
                .suppressed_blocked_until
                .is_some_and(|until| now < until)
            {
                tracker.last_state = Some(StatusState::Idle);
                tracker.hysteresis_until = None;
                VisualTransition {
                    visual_state: AgentVisualState::Idle,
                    raw_state: Some(StatusState::Idle),
                    became_done_unread: false,
                }
            } else {
                tracker.last_state = Some(StatusState::Blocked);
                tracker.last_working_at = None;
                tracker.hysteresis_until = None;
                tracker.inferred_done_unread = false;
                VisualTransition {
                    visual_state: AgentVisualState::Blocked,
                    raw_state: Some(StatusState::Blocked),
                    became_done_unread: false,
                }
            }
        }
        StatusState::Error => {
            tracker.last_state = Some(StatusState::Error);
            tracker.last_working_at = None;
            tracker.hysteresis_until = None;
            tracker.inferred_done_unread = false;
            let visual_state = if status_seen {
                AgentVisualState::Idle
            } else {
                AgentVisualState::Error
            };
            VisualTransition {
                visual_state,
                raw_state: Some(StatusState::Error),
                became_done_unread: false,
            }
        }
        StatusState::Working => {
            tracker.last_state = Some(StatusState::Working);
            tracker.last_working_at = Some(now);
            tracker.hysteresis_until = None;
            tracker.inferred_done_unread = false;
            VisualTransition {
                visual_state: AgentVisualState::Working,
                raw_state: Some(StatusState::Working),
                became_done_unread: false,
            }
        }
        StatusState::Done => {
            tracker.last_state = Some(StatusState::Done);
            tracker.last_working_at = None;
            tracker.hysteresis_until = None;
            let visual_state = if status_seen {
                tracker.inferred_done_unread = false;
                AgentVisualState::Idle
            } else {
                AgentVisualState::DoneUnread
            };
            VisualTransition {
                visual_state,
                raw_state: Some(StatusState::Done),
                became_done_unread: false,
            }
        }
        StatusState::Idle => {
            if let Some(last_work) = tracker.last_working_at {
                if now.saturating_duration_since(last_work) < HEURISTIC_HYSTERESIS {
                    tracker.hysteresis_until = Some(last_work + HEURISTIC_HYSTERESIS);
                    return VisualTransition {
                        visual_state: AgentVisualState::Working,
                        raw_state: Some(StatusState::Working),
                        became_done_unread: false,
                    };
                }
                tracker.last_working_at = None;
                tracker.hysteresis_until = None;
                tracker.last_state = Some(StatusState::Idle);
                return resolve_idle_unread(tracker, true, is_viewed);
            }
            tracker.hysteresis_until = None;
            tracker.last_state = Some(StatusState::Idle);
            resolve_idle_unread(tracker, false, is_viewed)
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

/// 从单个标签下各窗格的统一快照聚合 `TabHeaderMeta`（代表图标、视觉状态与进度条）。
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
    let mut best_progress: Option<(u8, u8, AgentVisualState)> = None;

    for &(idx, pane_id, is_active_pane) in panes {
        let Some(snap) = snapshots.get(&pane_id) else {
            continue;
        };
        if let Some(kind) = snap.agent_kind {
            ranked_badges.push((
                (snap.visual_state.priority(), is_active_pane, usize::MAX - idx),
                TabAgentBadge {
                    kind,
                    visual_state: snap.visual_state,
                    progress: snap.progress,
                },
            ));
        }
        if snap.visual_state.is_attention()
            && best_state.is_none_or(|cur| snap.visual_state.priority() > cur.priority())
        {
            best_state = Some(snap.visual_state);
        }
        if let Some(pct) = snap.progress
            && snap.visual_state != AgentVisualState::Ended
            && best_progress.is_none_or(|(prio, _, _)| snap.visual_state.priority() > prio)
        {
            best_progress = Some((snap.visual_state.priority(), pct, snap.visual_state));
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
        progress: best_progress.map(|(_, pct, _)| pct),
        progress_state: best_progress.map(|(_, _, st)| st),
    }
}

/// 懒构造窗格摘要：仅在面板或浮窗可见（`need_summary == true`）时拼接原生 OSC 7501 `title`/`msg`，
/// 平时置空且零堆分配。
fn extract_pane_summary(
    status: Option<&winc_pty::protocol::ProgramStatus>,
    need_summary: bool,
) -> String {
    if !need_summary {
        return String::new();
    }
    let Some(s) = status else {
        return String::new();
    };
    let title = s.title.as_deref().map(str::trim).filter(|v| !v.is_empty());
    let msg = s.msg.as_deref().map(str::trim).filter(|v| !v.is_empty());
    match (title, msg) {
        (Some(t), Some(m)) => format!("{t} · {m}"),
        (Some(t), None) => t.to_owned(),
        (None, Some(m)) => m.to_owned(),
        (None, None) => String::new(),
    }
}

/// 原地插入或更新单个窗格快照，返回该条目是否发生实质变更。
fn upsert_snapshot_in_place(
    cache: &mut HashMap<u16, PaneAgentSnapshot>,
    snap: PaneAgentSnapshot,
) -> bool {
    match cache.get_mut(&snap.pane_id) {
        Some(existing) if *existing == snap => false,
        Some(existing) => {
            *existing = snap;
            true
        }
        None => {
            cache.insert(snap.pane_id, snap);
            true
        }
    }
}

/// 清理已关闭窗格的快照缓存，返回是否移除了旧条目。
fn retain_live_snapshots(cache: &mut HashMap<u16, PaneAgentSnapshot>, live_ids: &[u16]) -> bool {
    let before = cache.len();
    cache.retain(|id, _| live_ids.contains(id));
    cache.len() != before
}

/// 原地同步标签头元数据缓存（复用 `live_ids` 缓冲并清理已关闭标签），返回是否有实质变化。
fn refresh_tab_header_map_in_place(
    cache: &mut HashMap<u16, TabHeaderMeta>,
    live_ids: &mut Vec<u16>,
    entries: impl IntoIterator<Item = (u16, TabHeaderMeta)>,
) -> bool {
    live_ids.clear();
    let mut changed = false;
    for (id, meta) in entries {
        live_ids.push(id);
        match cache.get_mut(&id) {
            Some(existing) if *existing == meta => {}
            Some(existing) => {
                *existing = meta;
                changed = true;
            }
            None => {
                cache.insert(id, meta);
                changed = true;
            }
        }
    }
    let before = cache.len();
    cache.retain(|id, _| live_ids.contains(id));
    if cache.len() != before {
        changed = true;
    }
    changed
}

/// 将新快照同步到 `cache`（移除已关闭标签），并返回是否有任何标签的图标或聚合视觉状态发生实质变化。
#[cfg(test)]
fn refresh_tab_header_map(
    cache: &mut HashMap<u16, TabHeaderMeta>,
    entries: impl IntoIterator<Item = (u16, TabHeaderMeta)>,
) -> bool {
    let mut live_ids = Vec::new();
    refresh_tab_header_map_in_place(cache, &mut live_ids, entries)
}

#[cfg(test)]
mod tests {
    use super::{
        AgentVisualState, HEURISTIC_HYSTERESIS, HeuristicPaneState, MANUAL_SUBMIT_BLOCKED_SUPPRESS,
        PaneAgentSnapshot, TabAgentBadge, TabHeaderMeta, agent_state_dot_color,
        aggregate_attention_level, aggregate_tab_header_from_panes, refresh_tab_header_map,
        resolve_pane_visual_state,
    };
    use crate::agent::AgentKind;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use winc_pty::protocol::StatusState;

    fn snapshot(
        pane_id: u16,
        agent_kind: Option<AgentKind>,
        visual_state: AgentVisualState,
        progress: Option<u8>,
    ) -> PaneAgentSnapshot {
        PaneAgentSnapshot {
            pane_id,
            agent_kind,
            agent_name: agent_kind.map(|k| k.display_name().to_owned()),
            visual_state,
            raw_state: None,
            status_kind: None,
            progress,
            inferred: false,
            approve_enter_only: false,
            summary: String::new(),
        }
    }

    #[test]
    fn unified_dot_colors_and_priority_aggregation() {
        let (themes, _) = crate::theme::Themes::load(None);
        let palette = crate::app::palette_for(&winc_config::Config::default(), &themes, true);
        assert_eq!(
            agent_state_dot_color(&palette, AgentVisualState::Blocked),
            Some(palette.warning)
        );
        assert_eq!(
            agent_state_dot_color(&palette, AgentVisualState::Error),
            Some(palette.error)
        );
        assert_eq!(
            agent_state_dot_color(&palette, AgentVisualState::Working),
            Some(palette.accent)
        );
        assert_eq!(
            agent_state_dot_color(&palette, AgentVisualState::DoneUnread),
            Some(palette.git_added)
        );
        assert_eq!(agent_state_dot_color(&palette, AgentVisualState::Idle), None);
        assert_eq!(agent_state_dot_color(&palette, AgentVisualState::Ended), None);

        let mut map = HashMap::new();
        map.insert(
            1,
            snapshot(1, Some(AgentKind::Claude), AgentVisualState::DoneUnread, None),
        );
        map.insert(
            2,
            snapshot(2, Some(AgentKind::Codex), AgentVisualState::Working, Some(65)),
        );
        assert_eq!(
            aggregate_attention_level(map.values()),
            Some(AgentVisualState::Working)
        );
        let meta = aggregate_tab_header_from_panes(&[(0, 1, true), (1, 2, false)], &map);
        assert_eq!(meta.visual_state, Some(AgentVisualState::Working));
        assert_eq!(
            meta.agent_badges,
            vec![
                TabAgentBadge {
                    kind: AgentKind::Codex,
                    visual_state: AgentVisualState::Working,
                    progress: Some(65),
                },
                TabAgentBadge {
                    kind: AgentKind::Claude,
                    visual_state: AgentVisualState::DoneUnread,
                    progress: None,
                },
            ]
        );
        assert_eq!(meta.progress, Some(65));
        assert_eq!(meta.progress_state, Some(AgentVisualState::Working));

        // 全部已读（Idle）后标签与角标状态同步熄灭。
        map.get_mut(&1).unwrap().visual_state = AgentVisualState::Idle;
        map.get_mut(&2).unwrap().visual_state = AgentVisualState::Idle;
        map.get_mut(&2).unwrap().progress = None;
        assert_eq!(aggregate_attention_level(map.values()), None);
        let idle_meta = aggregate_tab_header_from_panes(&[(0, 1, true), (1, 2, false)], &map);
        assert_eq!(idle_meta.visual_state, None);
        assert_eq!(idle_meta.progress, None);
    }

    #[test]
    fn native_status_seen_clears_done_and_error_but_keeps_blocked() {
        let now = Instant::now();
        let mut tracker = HeuristicPaneState::default();

        // Done 未读 -> DoneUnread，查看后 -> Idle。
        let r1 = resolve_pane_visual_state(
            false,
            Some((StatusState::Done, false)),
            false,
            false,
            now,
            &mut tracker,
        );
        assert_eq!(r1.visual_state, AgentVisualState::DoneUnread);
        let r2 = resolve_pane_visual_state(
            false,
            Some((StatusState::Done, false)),
            true,
            true,
            now,
            &mut tracker,
        );
        assert_eq!(r2.visual_state, AgentVisualState::Idle);

        // Error 未读 -> Error，查看后 -> Idle。
        let r3 = resolve_pane_visual_state(
            false,
            Some((StatusState::Error, false)),
            false,
            false,
            now,
            &mut tracker,
        );
        assert_eq!(r3.visual_state, AgentVisualState::Error);
        let r4 = resolve_pane_visual_state(
            false,
            Some((StatusState::Error, false)),
            true,
            true,
            now,
            &mut tracker,
        );
        assert_eq!(r4.visual_state, AgentVisualState::Idle);

        // Blocked 即使已查看仍保持 Blocked。
        let r5 = resolve_pane_visual_state(
            false,
            Some((StatusState::Blocked, false)),
            true,
            true,
            now,
            &mut tracker,
        );
        assert_eq!(r5.visual_state, AgentVisualState::Blocked);
    }

    #[test]
    fn native_working_then_cleared_or_idle_transitions_to_done_unread() {
        let t0 = Instant::now();
        let mut tracker = HeuristicPaneState::default();

        // 1) OpenCode 默认配置：原生 OSC 7501 Working -> 完成后 state=clear 退回启发式 Idle。
        let w = resolve_pane_visual_state(
            false,
            Some((StatusState::Working, false)),
            false,
            false,
            t0,
            &mut tracker,
        );
        assert_eq!(w.visual_state, AgentVisualState::Working);
        let done = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            false,
            false,
            t0 + HEURISTIC_HYSTERESIS,
            &mut tracker,
        );
        assert_eq!(done.visual_state, AgentVisualState::DoneUnread);
        assert!(done.became_done_unread);

        let seen = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            true,
            true,
            t0 + HEURISTIC_HYSTERESIS + Duration::from_millis(50),
            &mut tracker,
        );
        assert_eq!(seen.visual_state, AgentVisualState::Idle);

        // 2) 原生 Working -> 原生 Idle（后台窗格）也应跃迁为 DoneUnread，查看后熄灭。
        let mut tracker2 = HeuristicPaneState::default();
        let _ = resolve_pane_visual_state(
            false,
            Some((StatusState::Working, false)),
            false,
            false,
            t0,
            &mut tracker2,
        );
        let done2 = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, false)),
            false,
            false,
            t0 + Duration::from_millis(200),
            &mut tracker2,
        );
        assert_eq!(done2.visual_state, AgentVisualState::DoneUnread);
        assert!(done2.became_done_unread);
        let seen2 = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, false)),
            true,
            true,
            t0 + Duration::from_millis(300),
            &mut tracker2,
        );
        assert_eq!(seen2.visual_state, AgentVisualState::Idle);
    }

    #[test]
    fn heuristic_hysteresis_debounces_and_transitions_to_done_unread() {
        let t0 = Instant::now();
        let mut tracker = HeuristicPaneState::default();

        // 1) 启发式命中 Working。
        let w = resolve_pane_visual_state(
            false,
            Some((StatusState::Working, true)),
            false,
            false,
            t0,
            &mut tracker,
        );
        assert_eq!(w.visual_state, AgentVisualState::Working);
        assert!(!w.became_done_unread);
        assert!(tracker.hysteresis_until.is_none());

        // 2) 500ms 后短暂落回 Idle（仍在 1.5s 滞回内）：保持 Working 并挂一次性唤醒。
        let t1 = t0 + Duration::from_millis(500);
        let hold = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            false,
            false,
            t1,
            &mut tracker,
        );
        assert_eq!(hold.visual_state, AgentVisualState::Working);
        assert!(!hold.became_done_unread);
        assert_eq!(tracker.hysteresis_until, Some(t0 + HEURISTIC_HYSTERESIS));

        // 3) 达到 1.5s 静默且窗格不在视野内：跃迁为 DoneUnread 并首次触发通知标记。
        let t2 = t0 + HEURISTIC_HYSTERESIS;
        let done = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            false,
            false,
            t2,
            &mut tracker,
        );
        assert_eq!(done.visual_state, AgentVisualState::DoneUnread);
        assert!(done.became_done_unread);
        assert!(tracker.hysteresis_until.is_none());

        // 4) 再次刷新不重复触发通知标记。
        let still_done = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            false,
            false,
            t2 + Duration::from_millis(100),
            &mut tracker,
        );
        assert_eq!(still_done.visual_state, AgentVisualState::DoneUnread);
        assert!(!still_done.became_done_unread);

        // 5) 窗格切入视野（已读）后立即熄灭为 Idle。
        let seen = resolve_pane_visual_state(
            false,
            Some((StatusState::Idle, true)),
            true,
            true,
            t2 + Duration::from_millis(200),
            &mut tracker,
        );
        assert_eq!(seen.visual_state, AgentVisualState::Idle);
        assert!(!tracker.inferred_done_unread);

        // 6) 若未读完成后 Agent 退出回到普通 Shell（raw = None），应清空残留的 inferred_done_unread。
        tracker.inferred_done_unread = true;
        let back_to_shell = resolve_pane_visual_state(
            false,
            None,
            false,
            false,
            t2 + Duration::from_millis(300),
            &mut tracker,
        );
        assert_eq!(back_to_shell.visual_state, AgentVisualState::Idle);
        assert!(!tracker.inferred_done_unread);
    }

    #[test]
    fn manual_submit_suppresses_stale_heuristic_blocked_briefly() {
        let t0 = Instant::now();
        let mut tracker = HeuristicPaneState {
            suppressed_blocked_until: Some(t0 + MANUAL_SUBMIT_BLOCKED_SUPPRESS),
            ..HeuristicPaneState::default()
        };

        // 抑制窗口内，残留屏幕上的 Blocked 提示被压制为 Idle。
        let suppressed = resolve_pane_visual_state(
            false,
            Some((StatusState::Blocked, true)),
            true,
            true,
            t0 + Duration::from_millis(400),
            &mut tracker,
        );
        assert_eq!(suppressed.visual_state, AgentVisualState::Idle);

        // 超过 1.2s 后若屏幕仍为 Blocked，恢复显示 Blocked。
        let resumed = resolve_pane_visual_state(
            false,
            Some((StatusState::Blocked, true)),
            true,
            true,
            t0 + MANUAL_SUBMIT_BLOCKED_SUPPRESS,
            &mut tracker,
        );
        assert_eq!(resumed.visual_state, AgentVisualState::Blocked);
        assert!(tracker.suppressed_blocked_until.is_none());
    }

    #[test]
    fn tab_header_cache_returns_false_when_unchanged_and_true_on_icon_or_status_change() {
        let mut cache = HashMap::new();
        let initial = TabHeaderMeta {
            agent_badges: vec![TabAgentBadge {
                kind: AgentKind::Claude,
                visual_state: AgentVisualState::Working,
                progress: Some(40),
            }],
            visual_state: Some(AgentVisualState::Working),
            progress: Some(40),
            progress_state: Some(AgentVisualState::Working),
        };
        assert!(refresh_tab_header_map(&mut cache, [(1, initial.clone())]));
        assert_eq!(cache.get(&1), Some(&initial));

        // 相同内容再次刷新不应触发变更。
        assert!(!refresh_tab_header_map(&mut cache, [(1, initial.clone())]));

        // Agent 徽标列表变化应返回 true 并更新缓存。
        let icon_changed = TabHeaderMeta {
            agent_badges: vec![
                TabAgentBadge {
                    kind: AgentKind::Claude,
                    visual_state: AgentVisualState::Working,
                    progress: Some(40),
                },
                TabAgentBadge {
                    kind: AgentKind::Codex,
                    visual_state: AgentVisualState::Idle,
                    progress: None,
                },
            ],
            ..initial.clone()
        };
        assert!(refresh_tab_header_map(&mut cache, [(1, icon_changed.clone())]));
        assert_eq!(cache.get(&1), Some(&icon_changed));
        assert!(!refresh_tab_header_map(&mut cache, [(1, icon_changed.clone())]));

        // 聚合视觉状态变化应返回 true 并更新缓存。
        let status_changed = TabHeaderMeta {
            agent_badges: icon_changed.agent_badges.clone(),
            visual_state: Some(AgentVisualState::Blocked),
            progress: None,
            progress_state: None,
        };
        assert!(refresh_tab_header_map(&mut cache, [(1, status_changed.clone())]));
        assert_eq!(cache.get(&1), Some(&status_changed));

        // 关闭标签后应返回 true 并清理旧键。
        assert!(refresh_tab_header_map(&mut cache, std::iter::empty()));
        assert!(cache.is_empty());
    }

    #[test]
    fn animated_status_stays_active_when_error_and_working_coexist() {
        let mut map = HashMap::new();
        map.insert(
            1,
            snapshot(1, Some(AgentKind::Claude), AgentVisualState::Error, None),
        );
        map.insert(
            2,
            snapshot(2, Some(AgentKind::Codex), AgentVisualState::Working, None),
        );
        assert_eq!(
            aggregate_attention_level(map.values()),
            Some(AgentVisualState::Error)
        );
        assert!(super::has_animated_snapshot(map.values()));

        map.get_mut(&2).unwrap().visual_state = AgentVisualState::DoneUnread;
        assert!(!super::has_animated_snapshot(map.values()));
    }

    #[test]
    fn agent_status_anim_interval_relaxes_when_unfocused() {
        assert_eq!(
            super::agent_status_anim_interval(true),
            Duration::from_millis(50)
        );
        assert_eq!(
            super::agent_status_anim_interval(false),
            Duration::from_millis(100)
        );
    }

    #[test]
    fn lazy_summary_and_in_place_snapshot_sync_avoid_redundant_updates() {
        let status = winc_pty::protocol::ProgramStatus {
            state: StatusState::Working,
            kind: None,
            progress: Some(50),
            app: Some("Claude".to_owned()),
            title: Some("  Build  ".to_owned()),
            msg: Some("cargo test".to_owned()),
        };
        assert!(super::extract_pane_summary(Some(&status), false).is_empty());
        assert_eq!(
            super::extract_pane_summary(Some(&status), true),
            "Build · cargo test"
        );

        let mut cache = HashMap::new();
        let s1 = snapshot(1, Some(AgentKind::Claude), AgentVisualState::Working, Some(50));
        let s2 = snapshot(2, Some(AgentKind::Codex), AgentVisualState::Idle, None);
        assert!(super::upsert_snapshot_in_place(&mut cache, s1.clone()));
        assert!(super::upsert_snapshot_in_place(&mut cache, s2.clone()));
        // 相同内容原地同步不应标记变更。
        assert!(!super::upsert_snapshot_in_place(&mut cache, s1.clone()));
        // 仅保留存活窗格 1，应清理已关闭窗格 2 并报告变更。
        assert!(super::retain_live_snapshots(&mut cache, &[1]));
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key(&1));
        assert!(!super::retain_live_snapshots(&mut cache, &[1]));
    }

    #[test]
    fn header_animation_gate_uses_only_visible_badges() {
        let mut meta = TabHeaderMeta::default();
        assert!(!super::header_meta_has_animated_badge(&meta));

        // 无 Agent 徽标时，标签左侧的领先状态点由 aggregate visual_state 决定。
        meta.visual_state = Some(AgentVisualState::Working);
        assert!(super::header_meta_has_animated_badge(&meta));

        // 有徽标时只认真正绘制的前三个徽标，不看聚合的静态最高优先级。
        meta.agent_badges.push(TabAgentBadge {
            kind: AgentKind::Claude,
            visual_state: AgentVisualState::Error,
            progress: None,
        });
        assert!(!super::header_meta_has_animated_badge(&meta));
        meta.agent_badges[0].visual_state = AgentVisualState::Blocked;
        assert!(super::header_meta_has_animated_badge(&meta));
    }
}

