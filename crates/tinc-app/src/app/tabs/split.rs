//! 分屏布局操作：拆分、放大/还原、均分、交换、调整比例与方向导航。

use super::*;

impl TincApp {
    /// 拆分当前标签（左右分屏，`⌘D`）。
    pub fn split_active_tab(&mut self) {
        self.split_active_tab_axis(SplitAxis::Horizontal);
    }

    /// 拆分当前标签（上下分屏，`⇧⌘D`）。
    pub fn split_active_tab_down(&mut self) {
        self.split_active_tab_axis(SplitAxis::Vertical);
    }

    fn split_active_tab_axis(&mut self, axis: SplitAxis) {
        self.finish_rename(true);
        self.stash_inline_agent_for_switch();
        let Some(id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            self.new_tab(Vec::new());
            return;
        };
        self.split_pane_axis(id, axis);
    }

    /// 查找包含指定窗格 ID 的标签下标。
    pub(crate) fn tab_index_for_pane(&self, pane_id: u16) -> Option<usize> {
        self.tabs_state.tabs
            .iter()
            .position(|t| t.panes().any(|pane| pane.id == pane_id))
    }

    /// 返回指定窗格当前能否向右 / 向下拆分 `(can_split_right, can_split_down)`（供浮动工具栏与右键菜单共用）。
    pub(crate) fn split_pane_availability(&self, pane_id: u16) -> (bool, bool) {
        (
            self.check_split_pane_axis(pane_id, SplitAxis::Horizontal).is_ok(),
            self.check_split_pane_axis(pane_id, SplitAxis::Vertical).is_ok(),
        )
    }

    /// 校验包含 `pane_id` 的标签能否沿 `axis` 继续拆分（总数上限 25 且拆后满足最小可用宽高）。
    pub(crate) fn check_split_pane_axis(
        &self,
        pane_id: u16,
        axis: SplitAxis,
    ) -> Result<(), SplitLimit> {
        let Some(tab_idx) = self.tab_index_for_pane(pane_id) else {
            return Err(SplitLimit::Panes);
        };
        let tab = &self.tabs_state.tabs[tab_idx];
        let body = self.body_rect();
        if self.tabs_state.session_lifecycle.pending_spawns.is_empty() {
            if tab.pane_count() >= MAX_PANES_PER_TAB {
                return Err(SplitLimit::Panes);
            }
            return self
                .tabs_state.split_layouts
                .get(tab_idx)
                .map_or(Ok(()), |layout| layout.check_split_axis_in(body, pane_id, axis));
        }
        let pending_splits: Vec<(u16, SplitAxis, Option<u16>)> = self
            .tabs_state.session_lifecycle.pending_spawns
            .iter()
            .filter_map(|req| req.split_into.map(|(p, a)| (p, a, req.id)))
            .filter(|&(parent_id, _, _)| tab.panes().any(|pane| pane.id == parent_id))
            .collect();
        if tab.pane_count() + pending_splits.len() >= MAX_PANES_PER_TAB {
            return Err(SplitLimit::Panes);
        }
        let Some(layout) = self.tabs_state.split_layouts.get(tab_idx) else {
            return Ok(());
        };
        if pending_splits.is_empty() {
            layout.check_split_axis_in(body, pane_id, axis)
        } else {
            let mut root = layout.root.clone();
            for (idx, &(parent_id, pending_axis, req_id)) in pending_splits.iter().enumerate() {
                let new_id = req_id.unwrap_or_else(|| u16::MAX.saturating_sub(idx as u16));
                let _ = root.split_pane_balanced(parent_id, new_id, pending_axis);
            }
            root.check_split_axis_in(body, pane_id, axis)
        }
    }

    /// 统一校验并入队一次窗格拆分请求（供快捷键、浮动工具栏与 IPC/MCP 共用），返回分配或预留的窗格 ID。
    pub(in crate::app) fn enqueue_pane_split(
        &mut self,
        pane_id: u16,
        axis: SplitAxis,
        prealloc_id: bool,
        cwd: Vec<u8>,
        shell: Option<(String, Vec<String>)>,
        tag: Option<String>,
    ) -> Result<Option<u16>, SplitLimit> {
        self.check_split_pane_axis(pane_id, axis)?;
        let id = prealloc_id.then(|| self.alloc_pane_id());
        self.finish_rename(true);
        self.tabs_state.session_lifecycle.pending_spawns.push(PendingSpawn {
            id,
            cwd,
            split_into: Some((pane_id, axis)),
            shell,
            tag,
            env: Vec::new(),
            ssh_session: None,
        });
        self.start_helper();
        self.flush_spawns();
        self.request_redraw();
        Ok(id)
    }

    /// 沿指定方向拆分指定窗格（供窗格右上角浮动工具栏与快捷键共用）。
    pub(in crate::app) fn split_pane_axis(&mut self, pane_id: u16, axis: SplitAxis) {
        if self.tabs_state.agent_panel.pending_payload.is_some() {
            self.cancel_agent_pick();
        } else if self.focus == Focus::AgentPanel {
            self.set_focus(Focus::Terminal);
        }
        let Some(cwd) = self.pane_by_id(pane_id).map(|p| p.cwd.clone()) else {
            return;
        };
        if let Err(limit) = self.enqueue_pane_split(pane_id, axis, false, cwd, None, None) {
            self.show_notice_level(NoticeLevel::Info, limit.notice().to_owned());
        }
    }

    /// 临时最大化当前活动窗格，或从最大化状态还原分屏布局（`⇧⌘↩`）。
    pub fn toggle_zoom_pane(&mut self) {
        let Some(active_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            return;
        };
        self.toggle_zoom_pane_by_id(active_id);
    }

    /// 临时最大化指定窗格，或从最大化状态还原分屏布局。
    pub(in crate::app) fn toggle_zoom_pane_by_id(&mut self, pane_id: u16) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let Some(pos) = tab.pane_index(pane_id) else {
            return;
        };
        if pos != tab.pane_at() {
            self.focus_pane(pos);
        }
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        if layout.zoomed == Some(pane_id) {
            layout.zoomed = None;
        } else {
            layout.zoomed = Some(pane_id);
        }
        if self.focus == Focus::Find && self.find_bar_rect().is_none() {
            self.set_focus(Focus::Terminal);
        }
        self.sync_terminal_sizes();
        self.request_redraw();
    }

    /// 均分当前标签内的所有分屏比例（`⌥⌘=`）。
    pub fn equalize_splits(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        layout.equalize();
        self.sync_terminal_sizes();
        self.mark_state_dirty();
        self.request_redraw();
    }

    /// 将当前聚焦窗格与分屏序列中的下一个窗格互换位置（`⌥⌘O`）。
    pub fn swap_pane_next(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let order: Vec<u16> = tab.split_order().into_iter().map(|p| p.id).collect();
        if order.len() < 2 {
            return;
        }
        let active_id = tab.id;
        let Some(pos) = order.iter().position(|&id| id == active_id) else {
            return;
        };
        let next_id = order[(pos + 1) % order.len()];
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        if layout.swap_panes(active_id, next_id) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 键盘微调当前聚焦窗格沿指定轴的分屏比例（`⌃⌥⌘←/→/↑/↓`）。
    pub(crate) fn resize_active_pane(&mut self, axis: layout::SplitAxis, delta: f32) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let active_id = tab.id;
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        if layout.resize_pane(active_id, axis, delta) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    /// 按屏幕几何方向（`⌥⌘←/→/↑/↓`）在当前标签的拆分窗格间移动焦点。
    pub(crate) fn focus_pane_dir(&mut self, dir: PaneDir) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if tab.pane_count() < 2 {
            return;
        }
        let pane_order: Vec<u16> = tab.split_order().into_iter().map(|p| p.id).collect();
        let current_id = tab.id;
        let body = self.body_rect();
        let next = self
            .tabs_state.split_layouts
            .get(self.tabs_state.active)
            .and_then(|l| l.neighbor_in_dir(body, &pane_order, current_id, dir));
        if let Some(at) = next {
            self.focus_pane(at);
        }
    }

    /// 判断当前活动标签是否正处于单窗格放大状态。
    pub(crate) fn active_tab_zoomed(&self) -> bool {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return false;
        };
        self.tabs_state.split_layouts
            .get(self.tabs_state.active)
            .is_some_and(|layout| layout.is_zoomed(tab.pane_count()))
    }
}
