//! Agent 状态总览左侧边栏（参考 Winc 左侧边栏交互）：
//! 支持折叠/展开、平滑滑动、拖拽调宽、按紧急度排序、一键批准与防外部写入锁定。

use crate::app::terminal::TabMark;
use crate::i18n::{is_en, is_zh_hant, locale, tr};
use super::*;

/// 左侧 Agent 总览边栏默认宽度（逻辑像素）。
pub(crate) const DEFAULT_SIDEBAR_WIDTH: f32 = 260.0;
/// 左侧 Agent 总览边栏展开/收起滑动动画时长。
pub(crate) const SIDEBAR_ANIM: Duration = Duration::from_millis(160);
/// 浮层（Toast 与窗格小网格）滑入淡入动画时长（对齐 Winc `POPUP_IN`）。
pub(crate) const POPUP_IN: Duration = Duration::from_millis(150);
/// 浮层原地淡出动画时长（对齐 Winc `POPUP_OUT`）。
pub(crate) const POPUP_OUT: Duration = Duration::from_millis(110);

/// Agent 状态总览边栏内的可点击命中项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentPanelHit {
    /// 右边缘分隔线拖拽热区（调整宽度 / 双击重置）。
    Resize,
    /// 切换「仅 Agent / 全部」筛选按钮。
    FilterAgents,
    /// 关闭边栏按钮（选目标模式下取消发送）。
    Close,
    /// 选中并聚焦指定窗格行（选目标模式下直接发送载荷）。
    Row(u16),
    /// 选目标模式下行右侧发送图标按钮。
    SendTarget(u16),
    /// 快捷发送 `y` 回车以批准 `blocked` 窗格。
    Approve(u16),
    /// 多窗格标签右上角窗格数角标（悬停触发窗格小网格工具提示）。
    PaneBadge(usize),
    /// 浮动窗格小网格中的单个窗格格子（点击直接定位到该窗格）。
    PaneCell(u16),
    /// 浮动窗格小网格内格子右下角的一键批准按钮（直接发送 `y`/回车）。
    PaneCellApprove(u16),
    /// 浮动窗格小网格面板本体或过渡桥（保持浮层展开并阻止点击穿透）。
    Popover(usize),
    /// 边栏空白主体（阻止点击穿透到终端）。
    Sidebar,
}

/// 多窗格小网格浮层的锚点来源（Agent 边栏窗格数角标或顶部标签栏标签）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct PopoverAnchor {
    pub tab_idx: usize,
    pub anchor: Rect,
    pub from_tab_bar: bool,
}

/// 总览边栏中展示的单条快照（普通模式每项对应一个标签页；选目标模式对应单个目标窗格）。
#[derive(Debug, Clone)]
pub(crate) struct AgentPanelEntry {
    pub pane_id: u16,
    pub tab_idx: usize,
    /// 该标签包含的窗格总数（>= 2 时悬停弹出缩略窗格小网格）。
    pub pane_count: usize,
    pub is_active: bool,
    pub agent_kind: Option<crate::agent_setup::AgentKind>,
    pub has_agent: bool,
    pub state: Option<StatusState>,
    pub status_kind: Option<StatusKind>,
    /// 多窗格角标的聚合紧急度状态（仅在 `pane_count >= 2` 且存在 `Blocked/Error/Working` 时置位）。
    pub badge_state: Option<StatusState>,
    pub approve_enter_only: bool,
    pub locked: bool,
    /// 左上角状态小点（与顶部标签页共用 `TabMark` 语义与配色）。
    pub mark: Option<TabMark>,
    /// 预格式化的第一行标题（随缓存复用，避免每帧 `format!` / `clone`）。
    pub heading: String,
    /// 预格式化的第二行副标题（状态 + 摘要/目录，随缓存复用）。
    pub subtitle: String,
    pub ended: bool,
    pub priority: u8,
}

/// Agent 状态总览左侧边栏状态。
pub(crate) struct AgentPanelUi {
    /// 边栏是否展开。
    pub open: bool,
    /// 边栏宽度（逻辑像素）。
    pub width: f32,
    /// 是否仅显示检测到 Agent 的窗格。
    pub agents_only: bool,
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
    /// 本帧右侧边栏角标计算出的浮窗锚点（在 `agent_panel::draw` 写入、`draw_popover` 消费）。
    pub sidebar_popover_anchor: Option<PopoverAnchor>,
    /// 当前生效的多窗格小网格锚点。
    pub popover_anchor: Option<PopoverAnchor>,
    /// 当前多窗格小网格开始滑入淡入的时刻 `(tab_idx, from_tab_bar, started_at)`。
    pub popover_entered: Option<(usize, bool, Instant)>,
    /// 离开后正在原地淡出的多窗格小网格 `(tab_pane_id, anchor_rect, from_tab_bar, left_at)`。
    /// 存代表窗格 ID 而非 `tab_idx`，避免关闭或重排标签时误画其他标签布局。
    pub popover_leaving: Option<(u16, Rect, bool, Instant)>,
    /// 缓存的窗格总览列表，避免悬停/滚动/侧边栏动画帧重复扫描终端行并排序分配。
    pub(crate) cached_entries: Vec<AgentPanelEntry>,
    /// `cached_entries` 是否需要重建。
    cache_dirty: bool,
    /// 上次构建 `cached_entries` 时的视图键 `(active, active_pane_id, agents_only, picking_target, locale)`。
    cached_key: (usize, Option<u16>, bool, bool, winc_i18n::Locale),
    /// `cached_attention` 是否需要重建。
    attention_dirty: bool,
    /// 缓存的顶栏边栏按钮状态指示点。
    cached_attention: Option<StatusState>,
}

impl Default for AgentPanelUi {
    fn default() -> Self {
        Self {
            open: false,
            width: DEFAULT_SIDEBAR_WIDTH,
            agents_only: false,
            auto_opened_for_pick: false,
            motion: None,
            selected: 0,
            scroll: 0.0,
            max_scroll: 0.0,
            list_height: 0.0,
            pending_payload: None,
            hover: None,
            hits: Vec::new(),
            sidebar_popover_anchor: None,
            popover_anchor: None,
            popover_entered: None,
            popover_leaving: None,
            cached_entries: Vec::new(),
            cache_dirty: true,
            cached_key: (usize::MAX, None, false, false, winc_i18n::Locale::ZhCn),
            attention_dirty: true,
            cached_attention: None,
        }
    }
}

impl AgentPanelUi {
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
    /// 使 Agent 面板条目与顶栏状态指示点缓存失效（窗格内容/状态/标签/锁/顺序变化时调用）。
    pub(crate) fn invalidate_agent_panel_cache(&mut self) {
        self.agent_panel.cache_dirty = true;
        self.agent_panel.attention_dirty = true;
    }

    /// 返回已缓存的 Agent 面板窗格列表，仅在数据失效或视图键变化时重新扫描与排序。
    pub(crate) fn ensure_agent_panel_entries(&mut self) -> &[AgentPanelEntry] {
        let key = (
            self.active,
            self.tabs.get(self.active).map(|t| t.id),
            self.agent_panel.agents_only,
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

    /// 返回已缓存的顶栏边栏按钮状态指示点，仅在数据失效时重新扫描。
    pub(crate) fn agent_panel_attention_level_cached(&mut self) -> Option<StatusState> {
        if self.agent_panel.attention_dirty {
            self.agent_panel.cached_attention = self.agent_panel_attention_level();
            self.agent_panel.attention_dirty = false;
        }
        self.agent_panel.cached_attention
    }

    /// 构建左侧边栏条目列表：
    /// - 普通浏览模式：每项与顶栏一致只对应一个标签页，多窗格标签在悬停时通过浮动小网格定位具体窗格；
    /// - 「选择目标发送」模式：按窗格平铺并按紧急度排序，便于直接选中目标 Agent。
    pub(crate) fn agent_panel_entries(&self) -> Vec<AgentPanelEntry> {
        let picking_target = self.agent_panel.pending_payload.is_some();
        let mut out = Vec::new();
        for (tab_idx, tab) in self.tabs.iter().enumerate() {
            let pane_count = tab.pane_count();
            if picking_target {
                let active_pane_id = tab.id;
                for pane in tab.split_order() {
                    let is_active = tab_idx == self.active && pane.id == active_pane_id;
                    out.push(self.build_panel_entry(tab_idx, pane_count, pane, is_active, false));
                }
            } else {
                let agent_count = tab
                    .panes()
                    .filter(|p| ipc_ops::pane_agent_info(p).is_some())
                    .count();
                let has_agent = agent_count > 0;
                if self.agent_panel.agents_only && !has_agent {
                    continue;
                }
                let pane_count = if self.agent_panel.agents_only {
                    agent_count
                } else {
                    tab.pane_count()
                };
                // 代表窗格：优先取处于 Blocked/Error 的紧急窗格，否则取标签当前激活窗格；
                // 「仅 Agent」模式下仅在 Agent 窗格内选取，确保标题、副标题与点击目标直达 Agent。
                let rep = tab
                    .split_order()
                    .into_iter()
                    .filter(|p| {
                        !self.agent_panel.agents_only || ipc_ops::pane_agent_info(p).is_some()
                    })
                    .max_by_key(|p| {
                        let s = effective_status(p).map(|(st, _)| st.state);
                        match s {
                            Some(StatusState::Blocked) => 3,
                            Some(StatusState::Error) => 2,
                            _ if p.id == tab.id => 1,
                            _ => 0,
                        }
                    })
                    .unwrap_or(tab);
                let badge_state = if pane_count >= 2 {
                    tab.panes()
                        .filter(|p| {
                            !self.agent_panel.agents_only || ipc_ops::pane_agent_info(p).is_some()
                        })
                        .filter_map(|p| match effective_status(p).map(|(st, _)| st.state) {
                            Some(StatusState::Blocked) => Some((3u8, StatusState::Blocked)),
                            Some(StatusState::Error) => Some((2u8, StatusState::Error)),
                            _ if matches!(
                                p.ended,
                                Some(TabEnd::Exited(c)) if c != 0
                            ) || matches!(p.ended, Some(TabEnd::Disconnected)) =>
                            {
                                Some((2u8, StatusState::Error))
                            }
                            Some(StatusState::Working) => Some((1u8, StatusState::Working)),
                            _ => None,
                        })
                        .max_by_key(|&(rank, _)| rank)
                        .map(|(_, st)| st)
                } else {
                    None
                };
                let mut entry = self.build_panel_entry(
                    tab_idx,
                    pane_count,
                    rep,
                    tab_idx == self.active,
                    !self.agent_panel.agents_only,
                );
                entry.badge_state = badge_state;
                if entry.agent_kind.is_none() {
                    entry.agent_kind = ipc_ops::tab_agent_kind(tab);
                }
                entry.has_agent = has_agent;
                if entry.mark.is_none() {
                    entry.mark = if self.agent_panel.agents_only {
                        tab.panes()
                            .filter(|p| ipc_ops::pane_agent_info(p).is_some())
                            .find_map(TermTab::mark)
                    } else {
                        tab.group_mark()
                    };
                }
                out.push(entry);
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
        } else if self.agent_panel.agents_only {
            out.retain(|e| e.has_agent);
        }
        out
    }

    fn build_panel_entry(
        &self,
        tab_idx: usize,
        pane_count: usize,
        pane: &TermTab,
        is_active: bool,
        tab_level: bool,
    ) -> AgentPanelEntry {
        let eff = effective_status(pane);
        let status = eff.as_ref().map(|(s, _)| s);
        let (agent_kind, agent) = match ipc_ops::pane_agent_info(pane) {
            Some((kind, name)) => (kind, Some(name.to_owned())),
            None => (None, None),
        };
        let state = status.map(|s| s.state);
        let kind = status.and_then(|s| s.kind);
        let progress = status.and_then(|s| s.progress);
        let approve_enter_only = state == Some(StatusState::Blocked)
            && matches!(kind, None | Some(StatusKind::Permission))
            && ipc_ops::heuristic_press_enter_only(pane);
        let locked = self.is_pane_locked(pane.id);
        let priority = match state {
            Some(StatusState::Blocked) => 5,
            Some(StatusState::Error) => 4,
            Some(StatusState::Working) => 3,
            Some(StatusState::Done) => 2,
            Some(StatusState::Idle) if agent.is_some() => 1,
            _ if agent.is_some() => 1,
            _ => 0,
        };
        let summary = status
            .and_then(|s| {
                let parts: Vec<&str> = [s.title.as_deref(), s.msg.as_deref()]
                    .into_iter()
                    .flatten()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect();
                (!parts.is_empty()).then(|| parts.join(" · "))
            })
            .unwrap_or_else(|| last_nonempty_line(pane));
        let tag = self.pane_tags.get(&pane.id).map(String::as_str);
        let label = if tab_level {
            self.tabs
                .get(tab_idx)
                .map_or_else(|| pane.label(), TermTab::label)
        } else {
            pane.label()
        };
        let ended = pane.ended.is_some();
        let heading = match (agent.as_deref(), tag) {
            (Some(a), Some(t)) => format!("{a} #{t}"),
            (Some(a), None) => format!("{a} · {label}"),
            (None, Some(t)) => format!("#{t} · {label}"),
            (None, None) => label.to_owned(),
        };
        let state_label = format_status_label(ended, is_active, state, kind, progress);
        let cwd_short = if summary.is_empty() {
            crate::paths::shorten_home(&String::from_utf8_lossy(&pane.cwd))
        } else {
            String::new()
        };
        let detail = if !summary.is_empty() {
            summary.as_str()
        } else {
            cwd_short.as_str()
        };
        let subtitle = if detail.is_empty() {
            state_label
        } else {
            format!("{state_label} · {detail}")
        };
        let mark = if ended {
            None
        } else if state == Some(StatusState::Blocked) {
            Some(TabMark::Blocked)
        } else {
            pane.mark()
        };
        AgentPanelEntry {
            pane_id: pane.id,
            tab_idx,
            pane_count,
            is_active,
            agent_kind,
            has_agent: agent.is_some(),
            state,
            status_kind: kind,
            badge_state: None,
            approve_enter_only,
            locked,
            mark,
            heading,
            subtitle,
            ended,
            priority,
        }
    }

    /// 返回当前窗口内最紧急的 Agent 状态，用于顶栏边栏开关按钮的状态指示点。
    pub(crate) fn agent_panel_attention_level(&self) -> Option<StatusState> {
        let mut best: Option<(u8, StatusState)> = None;
        for tab in &self.tabs {
            for pane in tab.panes() {
                let Some((status, _)) = effective_status(pane) else {
                    continue;
                };
                let rank = match status.state {
                    StatusState::Blocked => 3,
                    StatusState::Error => 2,
                    StatusState::Working => 1,
                    _ => 0,
                };
                if rank > 0 && best.is_none_or(|(r, _)| rank > r) {
                    best = Some((rank, status.state));
                }
            }
        }
        best.map(|(_, s)| s)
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
        self.agent_panel.sidebar_popover_anchor = None;
        let prev = self.agent_panel.popover_anchor.take();
        self.agent_panel.popover_entered = None;
        if fade
            && self.animations_enabled()
            && let Some(anchor) = prev
            && let Some(tab) = self.tabs.get(anchor.tab_idx)
        {
            self.agent_panel.popover_leaving =
                Some((tab.id, anchor.anchor, anchor.from_tab_bar, Instant::now()));
        } else if !fade {
            self.agent_panel.popover_leaving = None;
        }
        if matches!(
            self.agent_panel.hover,
            Some(
                AgentPanelHit::PaneBadge(_)
                    | AgentPanelHit::Popover(_)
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
        if let Some(pane) = self.pane_by_id_mut(pane_id) {
            pane.mark_seen();
        }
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
        let Some(pane) = self.pane_by_id_mut(pane_id) else {
            return;
        };
        if pane.ended.is_some() {
            return;
        }
        pane.mark_seen();
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(b'\r');
        self.send_bytes_to_pane(pane_id, bytes);
        self.approve_cooldowns
            .insert(pane_id, Instant::now() + Duration::from_millis(900));
        self.invalidate_agent_panel_cache();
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
                if is_en() {
                    format!("Target pane {target_pane} is unavailable or exited")
                } else if is_zh_hant() {
                    format!("目標窗格 {target_pane} 無法使用或已結束")
                } else {
                    format!("目标窗格 {target_pane} 不可用或已退出")
                },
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
                    tr("未检测到其他运行中的 Agent 窗格：请先在另一标签或分屏启动 Claude / Antigravity / Codex 等 CLI Agent", "No other running Agent pane detected: start a CLI Agent (Claude / Antigravity / Codex) in another tab or split first")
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
            if is_en() { format!("From terminal pane:\n```\n{text}\n```\n") } else if is_zh_hant() { format!("以下來自終端機窗格：\n```\n{text}\n```\n") } else { format!("以下来自终端窗格：\n```\n{text}\n```\n") }
        } else {
            if is_en() { format!("From terminal pane (cwd: {cwd}):\n```\n{text}\n```\n") } else if is_zh_hant() { format!("以下來自終端機窗格（目錄：{cwd}）：\n```\n{text}\n```\n") } else { format!("以下来自终端窗格（目录：{cwd}）：\n```\n{text}\n```\n") }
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
                    if is_en() { format!("Command failed (exit code {code}, cwd: {cwd}):") } else if is_zh_hant() { format!("命令執行失敗（結束代碼 {code}，目錄：{cwd}）：") } else { format!("命令执行失败（退出码 {code}，目录：{cwd}）：") }
                }
                _ => if is_en() { format!("Command output (cwd: {cwd}):") } else if is_zh_hant() { format!("命令輸出（目錄：{cwd}）：") } else { format!("命令输出（目录：{cwd}）：") },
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
        const ROW_STEP: f32 = 54.0;
        const ROW_H: f32 = 50.0;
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

/// 格式化面板行副标题的状态前缀文本（仅在构建缓存条目或浮窗格状态时调用）。
pub(crate) fn format_status_label(
    ended: bool,
    is_active: bool,
    state: Option<StatusState>,
    kind: Option<StatusKind>,
    progress: Option<u8>,
) -> String {
    if ended {
        return tr("已退出", "Exited").to_owned();
    }
    match (state, kind) {
        (Some(StatusState::Blocked), Some(StatusKind::Permission)) => {
            tr("等待批准", "Approval").to_owned()
        }
        (Some(StatusState::Blocked), Some(StatusKind::Question)) => {
            tr("等待回答", "Question").to_owned()
        }
        (Some(StatusState::Blocked), Some(StatusKind::Auth)) => {
            tr("等待认证", "Auth").to_owned()
        }
        (Some(StatusState::Blocked), None) => tr("等待处理", "Blocked").to_owned(),
        (Some(StatusState::Error), _) => tr("出错", "Error").to_owned(),
        (Some(StatusState::Working), _) => match progress {
            Some(pct) => {
                if is_en() {
                    format!("Running {pct}%")
                } else if is_zh_hant() {
                    format!("執行 {pct}%")
                } else {
                    format!("运行 {pct}%")
                }
            }
            None => tr("运行中", "Running").to_owned(),
        },
        (Some(StatusState::Done), _) => tr("已完成", "Done").to_owned(),
        (Some(StatusState::Idle), _) => tr("空闲", "Idle").to_owned(),
        (None, _) => {
            if is_active {
                tr("当前", "Active").to_owned()
            } else {
                tr("终端", "Terminal").to_owned()
            }
        }
    }
}

/// 提取窗格可见屏幕最后一条非空文本行作为状态摘要。
fn last_nonempty_line(tab: &TermTab) -> String {
    tab.rows
        .iter()
        .rev()
        .map(|row| logical_text(row).trim())
        .find(|s| !s.is_empty())
        .map(|s| winc_pty::strip_ansi(s).into_owned())
        .unwrap_or_default()
}

