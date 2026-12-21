//! 终端标签内嵌套分屏布局树（支持左右/上下任意嵌套、分隔线拖拽与单窗格临时最大化）。

use cpui_render::Rect;
use winc_config::Json;

/// 分屏分隔间距（逻辑像素，对齐 Winc 岛屿卡片间距 `ISLAND_GAP`）。
pub(crate) const DIVIDER: f32 = crate::theme::ISLAND_GAP;
/// 拆分窗格最小宽度（逻辑像素，用于分隔线拖拽与窗口缩小时的下限保护）。
pub(crate) const PANE_MIN_W: f32 = 80.0;
/// 拆分窗格最小高度（逻辑像素，用于分隔线拖拽与窗口缩小时的下限保护）。
pub(crate) const PANE_MIN_H: f32 = 60.0;
/// 继续触发新拆分时要求每个同轴槽位至少保留的宽度（逻辑像素，保证可读列宽与浮动工具栏完整显示）。
pub(crate) const SPLIT_MIN_PANE_W: f32 = 160.0;
/// 继续触发新拆分时要求每个同轴槽位至少保留的高度（逻辑像素）。
pub(crate) const SPLIT_MIN_PANE_H: f32 = 80.0;

/// 分屏轴向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SplitAxis {
    /// 左右拆分（中间为竖直分隔线）。
    Horizontal,
    /// 上下拆分（中间为水平分隔线）。
    Vertical,
}

impl SplitAxis {
    /// 返回矩形沿该拆分轴向的跨度（横向取宽，纵向取高）。
    #[inline]
    fn span(self, rect: Rect) -> f32 {
        match self {
            Self::Horizontal => rect.w,
            Self::Vertical => rect.h,
        }
    }
}

/// 窗格方向导航的方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneDir {
    Left,
    Right,
    Up,
    Down,
}

/// 嵌套二叉分屏树节点。
#[derive(Debug, Clone)]
pub(crate) enum SplitNode {
    /// 叶子节点：对应一个窗格的唯一 ID（`TermTab::id`）。
    Pane(u16),
    /// 拆分容器节点：`first` 在左/上，`second` 在右/下。
    Split {
        axis: SplitAxis,
        /// 第一子树在可用空间（扣除分隔线后）中所占比例（`0.05..=0.95`）。
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

/// 布局计算产出的一条可交互分隔线。
#[derive(Debug, Clone, Copy)]
pub(crate) struct SplitDivider {
    /// 该分隔线所属的拆分方向（`Horizontal` 为竖线，`Vertical` 为横线）。
    pub axis: SplitAxis,
    /// 分隔线自身的绘制矩形（宽或高为 [`DIVIDER`]）。
    pub rect: Rect,
    /// 所属拆分节点的完整父矩形（拖动时用于计算比例）。
    pub parent_rect: Rect,
}

/// 单个标签的分屏布局、临时最大化、广播输入与固定标签状态。
#[derive(Debug, Clone)]
pub(crate) struct TabLayout {
    pub root: SplitNode,
    /// 当前临时最大化的窗格 ID；`None` 表示显示完整分屏布局。
    pub zoomed: Option<u16>,
    /// 是否将键盘、输入法与粘贴输入同时广播到本标签所有窗格。
    pub broadcast: bool,
    /// 该标签是否已固定在标签栏左侧（固定后不显示关闭按钮、中键不关闭）。
    pub pinned: bool,
}

/// 用于 `state.json` 持久化的分屏布局树（叶子保存 `panes` 数组下标）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SavedLayout {
    Pane(usize),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<SavedLayout>,
        second: Box<SavedLayout>,
    },
}

impl SplitNode {
    /// 在树中查找 `target_id` 并按 `axis` 拆分为 `(target_id, new_id)`。
    pub(crate) fn split_pane(&mut self, target_id: u16, new_id: u16, axis: SplitAxis) -> bool {
        match self {
            Self::Pane(id) if *id == target_id => {
                let first = Box::new(Self::Pane(target_id));
                let second = Box::new(Self::Pane(new_id));
                *self = Self::Split {
                    axis,
                    ratio: 0.5,
                    first,
                    second,
                };
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.split_pane(target_id, new_id, axis)
                    || second.split_pane(target_id, new_id, axis)
            }
        }
    }

    /// 在树中查找 `target_id` 并按 `axis` 拆分为 `(target_id, new_id)`，
    /// 随后仅对包含 `target_id` 的最内层连续同轴子树链按槽位权重局部均分，避免连拆越拆越窄且不扰动外层或正交分支。
    pub(crate) fn split_pane_balanced(
        &mut self,
        target_id: u16,
        new_id: u16,
        axis: SplitAxis,
    ) -> bool {
        if !self.split_pane(target_id, new_id, axis) {
            return false;
        }
        if self.rebalance_innermost_axis_chain(target_id, axis) {
            self.equalize_axis_chain(axis);
        }
        true
    }

    /// 自底向上定位包含 `target_id` 的最内层连续 `target_axis` 拆分链并在遇到首个异轴父节点处触发局部均分。
    /// 返回 `true` 表示当前子树本身仍处于该连续同轴链内（交由上层继续向上归并，直至异轴父节点或根节点）。
    fn rebalance_innermost_axis_chain(&mut self, target_id: u16, target_axis: SplitAxis) -> bool {
        match self {
            Self::Pane(id) => *id == target_id,
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                if first.rebalance_innermost_axis_chain(target_id, target_axis) {
                    if *axis == target_axis {
                        return true;
                    }
                    first.equalize_axis_chain(target_axis);
                } else if second.rebalance_innermost_axis_chain(target_id, target_axis) {
                    if *axis == target_axis {
                        return true;
                    }
                    second.equalize_axis_chain(target_axis);
                }
                false
            }
        }
    }

    /// 仅对连续同轴 `target_axis` 节点按 `axis_weight` 均分，遇到异轴节点或叶子即停止。
    fn equalize_axis_chain(&mut self, target_axis: SplitAxis) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
            && *axis == target_axis
        {
            let w1 = first.axis_weight(target_axis);
            let w2 = second.axis_weight(target_axis);
            *ratio = (w1 as f32 / (w1 + w2) as f32).clamp(0.05, 0.95);
            first.equalize_axis_chain(target_axis);
            second.equalize_axis_chain(target_axis);
        }
    }

    /// 零分配查找包含 `target_id` 的最外层连续 `split_axis` 拆分链在 `rect` 中的可用尺寸与当前槽位数 `(span_px, slots)`。
    fn enclosing_axis_span(
        &self,
        rect: Rect,
        target_id: u16,
        split_axis: SplitAxis,
        chain_top: Option<(f32, usize)>,
    ) -> Option<(f32, usize)> {
        match self {
            Self::Pane(id) if *id == target_id => {
                Some(chain_top.unwrap_or_else(|| (split_axis.span(rect), 1)))
            }
            Self::Pane(_) => None,
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let next_chain = if *axis == split_axis {
                    Some(chain_top.unwrap_or_else(|| {
                        (split_axis.span(rect), self.axis_weight(split_axis))
                    }))
                } else {
                    None
                };
                let (r1, _, r2) = split_rect(rect, *axis, *ratio);
                first
                    .enclosing_axis_span(r1, target_id, split_axis, next_chain)
                    .or_else(|| second.enclosing_axis_span(r2, target_id, split_axis, next_chain))
            }
        }
    }

    /// 按当前布局区域 `body` 校验将 `target_id` 沿 `axis` 拆分后，同轴各槽位是否仍满足最小可用宽高。
    pub(crate) fn check_split_axis_in(
        &self,
        body: Rect,
        target_id: u16,
        axis: SplitAxis,
    ) -> Result<(), crate::app::SplitLimit> {
        if body.w <= 1.0 || body.h <= 1.0 {
            return Ok(());
        }
        let Some((span, slots)) = self.enclosing_axis_span(body, target_id, axis, None) else {
            return Ok(());
        };
        let next_slots = slots + 1;
        let slot_size = (span - DIVIDER * slots as f32) / next_slots as f32;
        match axis {
            SplitAxis::Horizontal if slot_size < SPLIT_MIN_PANE_W => {
                Err(crate::app::SplitLimit::TooNarrow)
            }
            SplitAxis::Vertical if slot_size < SPLIT_MIN_PANE_H => {
                Err(crate::app::SplitLimit::TooShort)
            }
            _ => Ok(()),
        }
    }

    /// 查找指定窗格在 `body` 区域中的当前几何矩形（零分配，用于估算新拆分窗格初始尺寸）。
    pub(crate) fn pane_rect_in(&self, body: Rect, target_id: u16) -> Option<Rect> {
        match self {
            Self::Pane(id) if *id == target_id => Some(body),
            Self::Pane(_) => None,
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (r1, _, r2) = split_rect(body, *axis, *ratio);
                first
                    .pane_rect_in(r1, target_id)
                    .or_else(|| second.pane_rect_in(r2, target_id))
            }
        }
    }

    /// 从树中移除 `target_id`；若整棵树因此变空则返回 `true`。
    pub(crate) fn remove_pane(&mut self, target_id: u16) -> bool {
        match self {
            Self::Pane(id) => *id == target_id,
            Self::Split { first, second, .. } => {
                if let Self::Pane(id) = **first
                    && id == target_id
                {
                    let survivor = std::mem::replace(second.as_mut(), Self::Pane(0));
                    *self = survivor;
                    return false;
                }
                if let Self::Pane(id) = **second
                    && id == target_id
                {
                    let survivor = std::mem::replace(first.as_mut(), Self::Pane(0));
                    *self = survivor;
                    return false;
                }
                if first.remove_pane(target_id) {
                    let survivor = std::mem::replace(second.as_mut(), Self::Pane(0));
                    *self = survivor;
                    return false;
                }
                if second.remove_pane(target_id) {
                    let survivor = std::mem::replace(first.as_mut(), Self::Pane(0));
                    *self = survivor;
                    return false;
                }
                false
            }
        }
    }

    /// 将树中的 `old_id` 替换为 `new_id`（用于重启已退出窗格）。
    pub(crate) fn replace_pane(&mut self, old_id: u16, new_id: u16) -> bool {
        match self {
            Self::Pane(id) if *id == old_id => {
                *id = new_id;
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.replace_pane(old_id, new_id) || second.replace_pane(old_id, new_id)
            }
        }
    }

    /// 检查树中是否包含指定窗格 ID。
    pub(crate) fn contains(&self, target_id: u16) -> bool {
        match self {
            Self::Pane(id) => *id == target_id,
            Self::Split { first, second, .. } => {
                first.contains(target_id) || second.contains(target_id)
            }
        }
    }

    /// 递归计算缩略预览网格中每个窗格的矩形（按真实拆分比例缩放）。
    fn mini_layout_into(&self, rect: Rect, gap: f32, out: &mut Vec<(u16, Rect)>) {
        match self {
            Self::Pane(id) => out.push((*id, rect)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (r1, r2) = match axis {
                    SplitAxis::Horizontal => {
                        let room = (rect.w - gap).max(0.0);
                        let w1 = (room * ratio).round().clamp(0.0, room);
                        let w2 = (room - w1).max(0.0);
                        (
                            Rect::new(rect.x, rect.y, w1, rect.h),
                            Rect::new(rect.x + w1 + gap, rect.y, w2, rect.h),
                        )
                    }
                    SplitAxis::Vertical => {
                        let room = (rect.h - gap).max(0.0);
                        let h1 = (room * ratio).round().clamp(0.0, room);
                        let h2 = (room - h1).max(0.0);
                        (
                            Rect::new(rect.x, rect.y, rect.w, h1),
                            Rect::new(rect.x, rect.y + h1 + gap, rect.w, h2),
                        )
                    }
                };
                first.mini_layout_into(r1, gap, out);
                second.mini_layout_into(r2, gap, out);
            }
        }
    }

    /// 递归计算每个叶子窗格矩形及所有分隔线。
    fn layout_into(
        &self,
        rect: Rect,
        rects: &mut Vec<(u16, Rect)>,
        dividers: &mut Vec<SplitDivider>,
    ) {
        match self {
            Self::Pane(id) => rects.push((*id, rect)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (r1, div, r2) = split_rect(rect, *axis, *ratio);
                dividers.push(SplitDivider {
                    axis: *axis,
                    rect: div,
                    parent_rect: rect,
                });
                first.layout_into(r1, rects, dividers);
                second.layout_into(r2, rects, dividers);
            }
        }
    }

    /// 按先序索引更新指定拆分节点的比例。
    fn set_ratio_at(&mut self, target: usize, next_ratio: f32, cursor: &mut usize) -> bool {
        match self {
            Self::Pane(_) => false,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                let here = *cursor;
                *cursor += 1;
                if here == target {
                    *ratio = next_ratio.clamp(0.05, 0.95);
                    return true;
                }
                first.set_ratio_at(target, next_ratio, cursor)
                    || second.set_ratio_at(target, next_ratio, cursor)
            }
        }
    }

    /// 统计子树在指定轴向上连续同轴拆分的槽位数（叶子计 1，异轴嵌套整体计 1）。
    fn axis_weight(&self, target_axis: SplitAxis) -> usize {
        match self {
            Self::Pane(_) => 1,
            Self::Split {
                axis,
                first,
                second,
                ..
            } if *axis == target_axis => {
                first.axis_weight(target_axis) + second.axis_weight(target_axis)
            }
            Self::Split { .. } => 1,
        }
    }

    /// 递归按同轴槽位权重均分整棵拆分树的所有分屏比例（3 个及以上同向窗格亦可真正等宽/等高）。
    pub(crate) fn equalize(&mut self) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        {
            let w1 = first.axis_weight(*axis);
            let w2 = second.axis_weight(*axis);
            *ratio = (w1 as f32 / (w1 + w2) as f32).clamp(0.05, 0.95);
            first.equalize();
            second.equalize();
        }
    }

    /// 沿指定轴调整包含 `target_id` 的最内层分屏比例。
    pub(crate) fn resize_pane(&mut self, target_id: u16, axis: SplitAxis, delta: f32) -> bool {
        match self {
            Self::Pane(_) => false,
            Self::Split {
                axis: node_axis,
                ratio,
                first,
                second,
            } => {
                if first.resize_pane(target_id, axis, delta)
                    || second.resize_pane(target_id, axis, delta)
                {
                    return true;
                }
                if *node_axis == axis && (first.contains(target_id) || second.contains(target_id)) {
                    let next = (*ratio + delta).clamp(0.15, 0.85);
                    if (next - *ratio).abs() > f32::EPSILON {
                        *ratio = next;
                        return true;
                    }
                }
                false
            }
        }
    }

    /// 交换树中两个窗格 ID 的位置（仅当两者同时存在于树中时生效）。
    pub(crate) fn swap_panes(&mut self, a: u16, b: u16) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.swap_leaf_ids(a, b);
        true
    }

    fn swap_leaf_ids(&mut self, a: u16, b: u16) {
        match self {
            Self::Pane(id) if *id == a => *id = b,
            Self::Pane(id) if *id == b => *id = a,
            Self::Pane(_) => {}
            Self::Split { first, second, .. } => {
                first.swap_leaf_ids(a, b);
                second.swap_leaf_ids(a, b);
            }
        }
    }

    /// 转换为持久化结构（使用 `pane_order` 中的下标）。
    pub(crate) fn to_saved(&self, pane_order: &[u16]) -> Option<SavedLayout> {
        match self {
            Self::Pane(id) => pane_order
                .iter()
                .position(|&p| p == *id)
                .map(SavedLayout::Pane),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.to_saved(pane_order), second.to_saved(pane_order)) {
                (Some(a), Some(b)) => Some(SavedLayout::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            },
        }
    }

    /// 从持久化结构恢复（按 `pane_ids` 将下标映射为新分配的窗格 ID；校验去重与完整性）。
    pub(crate) fn from_saved(saved: &SavedLayout, pane_ids: &[u16]) -> Option<Self> {
        fn build(saved: &SavedLayout, pane_ids: &[u16], seen: &mut [bool]) -> Option<SplitNode> {
            match saved {
                SavedLayout::Pane(idx) => {
                    let &id = pane_ids.get(*idx)?;
                    if seen[*idx] {
                        return None;
                    }
                    seen[*idx] = true;
                    Some(SplitNode::Pane(id))
                }
                SavedLayout::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => match (
                    build(first, pane_ids, seen),
                    build(second, pane_ids, seen),
                ) {
                    (Some(a), Some(b)) => Some(SplitNode::Split {
                        axis: *axis,
                        ratio: ratio.clamp(0.05, 0.95),
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                },
            }
        }
        let mut seen = vec![false; pane_ids.len()];
        let node = build(saved, pane_ids, &mut seen)?;
        seen.into_iter().all(|v| v).then_some(node)
    }
}

impl TabLayout {
    /// 构造仅包含单个窗格的布局。
    pub(crate) fn single(id: u16) -> Self {
        Self {
            root: SplitNode::Pane(id),
            zoomed: None,
            broadcast: false,
            pinned: false,
        }
    }

    /// 从旧版横向份额列表构造等效的水平嵌套布局（保证旧版 `state.json` 兼容）。
    pub(crate) fn from_horizontal_panes(panes: &[(u16, f32)]) -> Self {
        fn build(slice: &[(u16, f32)]) -> SplitNode {
            if slice.len() <= 1 {
                return SplitNode::Pane(slice.first().map_or(0, |&(id, _)| id));
            }
            let total: f32 = slice.iter().map(|(_, s)| s.max(0.01)).sum();
            let first_share = slice[0].1.max(0.01);
            let ratio = (first_share / total.max(0.01)).clamp(0.05, 0.95);
            SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio,
                first: Box::new(SplitNode::Pane(slice[0].0)),
                second: Box::new(build(&slice[1..])),
            }
        }
        Self {
            root: build(panes),
            zoomed: None,
            broadcast: false,
            pinned: false,
        }
    }

    /// 按 `axis` 拆分 `target_id` 为 `(target_id, new_id)`，同轴局部均分并自动退出放大模式以便立即可见。
    pub(crate) fn split_pane(&mut self, target_id: u16, new_id: u16, axis: SplitAxis) {
        self.zoomed = None;
        if !self.root.split_pane_balanced(target_id, new_id, axis) {
            let old = std::mem::replace(&mut self.root, SplitNode::Pane(0));
            self.root = SplitNode::Split {
                axis,
                ratio: 0.5,
                first: Box::new(old),
                second: Box::new(SplitNode::Pane(new_id)),
            };
        }
    }

    /// 从布局中移除已关闭的窗格；若被放大窗格被关闭则退出放大模式，仅剩单窗格时自动关闭广播。
    pub(crate) fn remove_pane(&mut self, target_id: u16) {
        let _ = self.root.remove_pane(target_id);
        if self.zoomed == Some(target_id) || matches!(self.root, SplitNode::Pane(_)) {
            self.zoomed = None;
        }
        if matches!(self.root, SplitNode::Pane(_)) {
            self.broadcast = false;
        }
    }

    /// 将重启前的 `old_id` 替换为 `new_id`。
    pub(crate) fn replace_pane(&mut self, old_id: u16, new_id: u16) {
        let _ = self.root.replace_pane(old_id, new_id);
        if self.zoomed == Some(old_id) {
            self.zoomed = Some(new_id);
        }
    }

    /// 按当前窗口内容区 `body` 校验将 `target_id` 沿 `axis` 拆分是否满足最小可用宽高。
    pub(crate) fn check_split_axis_in(
        &self,
        body: Rect,
        target_id: u16,
        axis: SplitAxis,
    ) -> Result<(), crate::app::SplitLimit> {
        self.root.check_split_axis_in(body, target_id, axis)
    }

    /// 估算将 `target_id` 沿 `axis` 拆分后新窗格的近似矩形（用于 PTY 派生初始尺寸）。
    pub(crate) fn estimated_split_rect(
        &self,
        body: Rect,
        target_id: u16,
        axis: SplitAxis,
    ) -> Rect {
        let base = self.root.pane_rect_in(body, target_id).unwrap_or(body);
        split_rect(base, axis, 0.5).2
    }

    /// 当前是否处于单窗格放大状态（仅在多于 1 个窗格时有效）。
    pub(crate) fn is_zoomed(&self, pane_count: usize) -> bool {
        pane_count > 1 && self.zoomed.is_some_and(|id| self.root.contains(id))
    }

    /// 为左侧边栏浮动小面板计算该标签所有拆分窗格的缩略网格矩形。
    pub(crate) fn mini_layout(&self, rect: Rect, gap: f32) -> Vec<(u16, Rect)> {
        let mut out = Vec::new();
        self.root.mini_layout_into(rect, gap, &mut out);
        out
    }

    /// 计算与 `pane_order` 一一对应的矩形列表（放大模式下隐藏窗格为 `None`）及所有分隔线。
    pub(crate) fn compute(
        &self,
        body: Rect,
        pane_order: &[u16],
    ) -> (Vec<Option<Rect>>, Vec<SplitDivider>) {
        if let Some(zoom_id) = self.zoomed
            && pane_order.len() > 1
            && pane_order.contains(&zoom_id)
        {
            let rects = pane_order
                .iter()
                .map(|&id| (id == zoom_id).then_some(body))
                .collect();
            return (rects, Vec::new());
        }
        let mut raw = Vec::with_capacity(pane_order.len());
        let mut dividers = Vec::new();
        self.root.layout_into(body, &mut raw, &mut dividers);
        let rects = pane_order
            .iter()
            .map(|&id| raw.iter().find(|&&(pid, _)| pid == id).map(|&(_, r)| r))
            .collect();
        (rects, dividers)
    }

    /// 拖动第 `index` 条分隔线到 `(x, y)`，按轴向更新对应拆分节点的比例。
    pub(crate) fn drag_divider(&mut self, index: usize, x: f32, y: f32, body: Rect) -> bool {
        let mut raw = Vec::new();
        let mut dividers = Vec::new();
        self.root.layout_into(body, &mut raw, &mut dividers);
        let Some(div) = dividers.get(index) else {
            return false;
        };
        let parent = div.parent_rect;
        let next_ratio = match div.axis {
            SplitAxis::Horizontal => {
                let total = parent.w - DIVIDER;
                if total < PANE_MIN_W * 2.0 {
                    return false;
                }
                let first = (x - parent.x).clamp(PANE_MIN_W, total - PANE_MIN_W);
                first / total
            }
            SplitAxis::Vertical => {
                let total = parent.h - DIVIDER;
                if total < PANE_MIN_H * 2.0 {
                    return false;
                }
                let first = (y - parent.y).clamp(PANE_MIN_H, total - PANE_MIN_H);
                first / total
            }
        };
        let mut cursor = 0;
        self.root.set_ratio_at(index, next_ratio, &mut cursor)
    }

    /// 双击第 `index` 条分隔线时重置比例为 `0.5`。
    pub(crate) fn reset_divider(&mut self, index: usize) -> bool {
        let mut cursor = 0;
        self.root.set_ratio_at(index, 0.5, &mut cursor)
    }

    /// 均分所有嵌套分屏比例，并退出单窗格放大状态。
    pub(crate) fn equalize(&mut self) {
        self.zoomed = None;
        self.root.equalize();
    }

    /// 沿 `axis` 微调包含 `target_id` 的最内层分屏比例（放大状态下不生效）。
    pub(crate) fn resize_pane(&mut self, target_id: u16, axis: SplitAxis, delta: f32) -> bool {
        if self.zoomed.is_some() {
            return false;
        }
        self.root.resize_pane(target_id, axis, delta)
    }

    /// 交换两个窗格在分屏树中的位置，并退出单窗格放大状态。
    pub(crate) fn swap_panes(&mut self, a: u16, b: u16) -> bool {
        if self.root.swap_panes(a, b) {
            self.zoomed = None;
            true
        } else {
            false
        }
    }

    /// 查找 `current_id` 在指定方向 `dir` 上最邻近的窗格下标（对应 `pane_order`）。
    pub(crate) fn neighbor_in_dir(
        &self,
        body: Rect,
        pane_order: &[u16],
        current_id: u16,
        dir: PaneDir,
    ) -> Option<usize> {
        let mut raw = Vec::with_capacity(pane_order.len());
        let mut dividers = Vec::new();
        self.root.layout_into(body, &mut raw, &mut dividers);
        let cur = raw.iter().find(|&&(id, _)| id == current_id)?.1;
        let cur_cx = cur.x + cur.w * 0.5;
        let cur_cy = cur.y + cur.h * 0.5;

        let mut best: Option<(usize, f32, f32)> = None;
        for (idx, &id) in pane_order.iter().enumerate() {
            if id == current_id {
                continue;
            }
            let Some(&(_, r)) = raw.iter().find(|&&(pid, _)| pid == id) else {
                continue;
            };
            let (primary_gap, overlap, perp_dist) = match dir {
                PaneDir::Left => {
                    if r.right() > cur.x + 2.0 {
                        continue;
                    }
                    let overlap = (cur.bottom().min(r.bottom()) - cur.y.max(r.y)).max(0.0);
                    let dy = ((r.y + r.h * 0.5) - cur_cy).abs();
                    (cur.x - r.right(), overlap, dy)
                }
                PaneDir::Right => {
                    if r.x < cur.right() - 2.0 {
                        continue;
                    }
                    let overlap = (cur.bottom().min(r.bottom()) - cur.y.max(r.y)).max(0.0);
                    let dy = ((r.y + r.h * 0.5) - cur_cy).abs();
                    (r.x - cur.right(), overlap, dy)
                }
                PaneDir::Up => {
                    if r.bottom() > cur.y + 2.0 {
                        continue;
                    }
                    let overlap = (cur.right().min(r.right()) - cur.x.max(r.x)).max(0.0);
                    let dx = ((r.x + r.w * 0.5) - cur_cx).abs();
                    (cur.y - r.bottom(), overlap, dx)
                }
                PaneDir::Down => {
                    if r.y < cur.bottom() - 2.0 {
                        continue;
                    }
                    let overlap = (cur.right().min(r.right()) - cur.x.max(r.x)).max(0.0);
                    let dx = ((r.x + r.w * 0.5) - cur_cx).abs();
                    (r.y - cur.bottom(), overlap, dx)
                }
            };
            if overlap <= 0.5 {
                continue;
            }
            // 优先选紧邻（主轴距离最小）且垂直方向中心最接近的窗格。
            let score = (primary_gap.max(0.0), perp_dist);
            if best.is_none_or(|(_, g, d)| score.0 < g - 0.5 || ((score.0 - g).abs() <= 0.5 && score.1 < d)) {
                best = Some((idx, score.0, score.1));
            }
        }
        best.map(|(idx, _, _)| idx)
    }
}

fn split_rect(rect: Rect, axis: SplitAxis, ratio: f32) -> (Rect, Rect, Rect) {
    match axis {
        SplitAxis::Horizontal => {
            let room = (rect.w - DIVIDER).max(0.0);
            let min_w = PANE_MIN_W.min(room * 0.5);
            let w1 = (room * ratio).floor().clamp(min_w, (room - min_w).max(0.0));
            let w2 = (room - w1).max(0.0);
            let first = Rect::new(rect.x, rect.y, w1, rect.h);
            let div = Rect::new(rect.x + w1, rect.y, DIVIDER, rect.h);
            let second = Rect::new(rect.x + w1 + DIVIDER, rect.y, w2, rect.h);
            (first, div, second)
        }
        SplitAxis::Vertical => {
            let room = (rect.h - DIVIDER).max(0.0);
            let min_h = PANE_MIN_H.min(room * 0.5);
            let h1 = (room * ratio).floor().clamp(min_h, (room - min_h).max(0.0));
            let h2 = (room - h1).max(0.0);
            let first = Rect::new(rect.x, rect.y, rect.w, h1);
            let div = Rect::new(rect.x, rect.y + h1, rect.w, DIVIDER);
            let second = Rect::new(rect.x, rect.y + h1 + DIVIDER, rect.w, h2);
            (first, div, second)
        }
    }
}

#[cfg(test)]
mod grid_limit_tests {
    use cpui_render::Rect;

    use super::{DIVIDER, SPLIT_MIN_PANE_H, SPLIT_MIN_PANE_W, SplitAxis, SplitNode};
    use crate::app::SplitLimit;

    #[test]
    fn same_axis_splits_rebalance_evenly_without_disturbing_orthogonal_branches() {
        let mut root = SplitNode::Pane(1);
        assert!(root.split_pane_balanced(1, 2, SplitAxis::Horizontal));
        assert!(root.split_pane_balanced(2, 3, SplitAxis::Horizontal));
        assert!(root.split_pane_balanced(3, 4, SplitAxis::Horizontal));
        let body = Rect::new(0.0, 0.0, 1000.0 + DIVIDER * 3.0, 600.0);
        for id in 1..=4u16 {
            let r = root.pane_rect_in(body, id).unwrap();
            assert!((r.w - 250.0).abs() <= DIVIDER, "pane {id} width {} != 250", r.w);
        }

        // 在第 2 列内纵向拆分两次，第 2 列均分为 3 行，且不改变外层 4 列等宽。
        assert!(root.split_pane_balanced(2, 5, SplitAxis::Vertical));
        assert!(root.split_pane_balanced(5, 6, SplitAxis::Vertical));
        let r1 = root.pane_rect_in(body, 1).unwrap();
        let r2 = root.pane_rect_in(body, 2).unwrap();
        let r5 = root.pane_rect_in(body, 5).unwrap();
        let r6 = root.pane_rect_in(body, 6).unwrap();
        assert!((r1.w - 250.0).abs() <= DIVIDER);
        assert!((r2.h - r5.h).abs() <= DIVIDER && (r5.h - r6.h).abs() <= DIVIDER);

        // 嵌套异轴回归测试：H(1, V(2, H(3, 4))) 中把窗格 1 调宽至 0.7 后再横拆窗格 3，
        // 仅内层 H(3, 5, 4) 等分，外层窗格 1 的自定义比例 0.7 不得被破坏。
        let mut nested = SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.7,
            first: Box::new(SplitNode::Pane(1)),
            second: Box::new(SplitNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(SplitNode::Pane(2)),
                second: Box::new(SplitNode::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(SplitNode::Pane(3)),
                    second: Box::new(SplitNode::Pane(4)),
                }),
            }),
        };
        assert!(nested.split_pane_balanced(3, 5, SplitAxis::Horizontal));
        let outer = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let p1 = nested.pane_rect_in(outer, 1).unwrap();
        let p3 = nested.pane_rect_in(outer, 3).unwrap();
        let p5 = nested.pane_rect_in(outer, 5).unwrap();
        let p4 = nested.pane_rect_in(outer, 4).unwrap();
        assert!((p1.w - (1000.0 - DIVIDER) * 0.7).abs() <= 2.0);
        assert!((p3.w - p5.w).abs() <= DIVIDER && (p5.w - p4.w).abs() <= DIVIDER);
    }

    #[test]
    fn adaptive_min_size_scales_with_window_dimensions() {
        // 窄窗 700px：最多容纳 4 列（4×160 + 3×DIVIDER <= 700），第 5 列被拦。
        let narrow = Rect::new(0.0, 0.0, 700.0, 400.0);
        let mut root = SplitNode::Pane(1);
        for next_id in 2..=4u16 {
            assert_eq!(
                root.check_split_axis_in(narrow, next_id - 1, SplitAxis::Horizontal),
                Ok(())
            );
            assert!(root.split_pane_balanced(next_id - 1, next_id, SplitAxis::Horizontal));
        }
        assert_eq!(
            root.check_split_axis_in(narrow, 4, SplitAxis::Horizontal),
            Err(SplitLimit::TooNarrow)
        );
        // 同一布局放到 1600px 宽屏上可以继续拆出第 5、6、7、8 列。
        let wide = Rect::new(0.0, 0.0, 1600.0, 400.0);
        assert_eq!(root.check_split_axis_in(wide, 4, SplitAxis::Horizontal), Ok(()));

        // 纵向最小高度同理。
        let short = Rect::new(0.0, 0.0, 800.0, SPLIT_MIN_PANE_H * 2.0 + DIVIDER - 4.0);
        assert_eq!(
            SplitNode::Pane(1).check_split_axis_in(short, 1, SplitAxis::Vertical),
            Err(SplitLimit::TooShort)
        );
        let tall = Rect::new(0.0, 0.0, SPLIT_MIN_PANE_W * 2.0 + DIVIDER + 4.0, 400.0);
        assert_eq!(
            SplitNode::Pane(1).check_split_axis_in(tall, 1, SplitAxis::Horizontal),
            Ok(())
        );
    }
}

impl SavedLayout {
    /// 序列化为紧凑 JSON 片段供 `state.json` 保存。
    pub(crate) fn to_json(&self) -> String {
        match self {
            Self::Pane(idx) => idx.to_string(),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let axis_str = match axis {
                    SplitAxis::Horizontal => "h",
                    SplitAxis::Vertical => "v",
                };
                format!(
                    r#"{{"axis":"{axis_str}","ratio":{ratio:.3},"first":{},"second":{}}}"#,
                    first.to_json(),
                    second.to_json()
                )
            }
        }
    }

    /// 从 `Json` 反序列化持久化布局树。
    pub(crate) fn from_json(json: &Json) -> Option<Self> {
        if let Some(n) = json.as_number() {
            return (n >= 0.0).then_some(Self::Pane(n as usize));
        }
        let obj = json.as_object()?;
        let axis = match obj.get("axis").and_then(Json::as_str)? {
            "h" | "horizontal" => SplitAxis::Horizontal,
            "v" | "vertical" => SplitAxis::Vertical,
            _ => return None,
        };
        let ratio = obj
            .get("ratio")
            .and_then(Json::as_number)
            .map_or(0.5, |r| (r as f32).clamp(0.05, 0.95));
        let first = Self::from_json(obj.get("first")?)?;
        let second = Self::from_json(obj.get("second")?)?;
        Some(Self::Split {
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_split_and_directional_navigation() {
        let mut layout = TabLayout::single(1);
        layout.split_pane(1, 2, SplitAxis::Horizontal);
        layout.split_pane(2, 3, SplitAxis::Vertical);
        let body = Rect::new(0.0, 0.0, 1000.0 + DIVIDER, 600.0 + DIVIDER);
        let order = [1, 2, 3];
        let (rects, divs) = layout.compute(body, &order);
        assert_eq!(divs.len(), 2);
        assert_eq!(divs[0].axis, SplitAxis::Horizontal);
        assert_eq!(divs[1].axis, SplitAxis::Vertical);
        let r1 = rects[0].unwrap();
        let r2 = rects[1].unwrap();
        let r3 = rects[2].unwrap();
        assert!((r1.w - 500.0).abs() < 1.0);
        assert!((r2.h - 300.0).abs() < 1.0);
        assert!((r3.h - 300.0).abs() < 1.0);

        assert_eq!(layout.neighbor_in_dir(body, &order, 1, PaneDir::Right), Some(1));
        assert_eq!(layout.neighbor_in_dir(body, &order, 2, PaneDir::Down), Some(2));
        assert_eq!(layout.neighbor_in_dir(body, &order, 3, PaneDir::Up), Some(1));
        assert_eq!(layout.neighbor_in_dir(body, &order, 3, PaneDir::Left), Some(0));
    }

    #[test]
    fn zoom_hides_siblings_and_restores_cleanly() {
        let mut layout = TabLayout::single(1);
        layout.split_pane(1, 2, SplitAxis::Vertical);
        layout.zoomed = Some(2);
        let body = Rect::new(0.0, 36.0, 800.0, 600.0);
        let (rects, divs) = layout.compute(body, &[1, 2]);
        assert!(divs.is_empty());
        assert!(rects[0].is_none());
        assert_eq!(rects[1], Some(body));

        layout.remove_pane(2);
        assert_eq!(layout.zoomed, None);
        assert!(matches!(layout.root, SplitNode::Pane(1)));
    }

    #[test]
    fn saved_layout_roundtrip() {
        let mut layout = TabLayout::single(10);
        layout.split_pane(10, 20, SplitAxis::Horizontal);
        layout.split_pane(20, 30, SplitAxis::Vertical);
        let saved = layout.root.to_saved(&[10, 20, 30]).unwrap();
        let json_str = saved.to_json();
        let parsed = Json::parse(&json_str).unwrap();
        let decoded = SavedLayout::from_json(&parsed).unwrap();
        assert_eq!(saved, decoded);
    }

    #[test]
    fn from_saved_rejects_duplicate_or_missing_pane_indices() {
        let dup = SavedLayout::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(SavedLayout::Pane(0)),
            second: Box::new(SavedLayout::Pane(0)),
        };
        assert!(SplitNode::from_saved(&dup, &[10, 20]).is_none());

        let missing = SavedLayout::Pane(0);
        assert!(SplitNode::from_saved(&missing, &[10, 20]).is_none());

        let valid = SavedLayout::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(SavedLayout::Pane(0)),
            second: Box::new(SavedLayout::Pane(1)),
        };
        assert!(SplitNode::from_saved(&valid, &[10, 20]).is_some());
    }

    #[test]
    fn equalize_and_swap_panes_work() {
        let mut layout = TabLayout::single(1);
        layout.split_pane(1, 2, SplitAxis::Horizontal);
        layout.split_pane(2, 3, SplitAxis::Vertical);
        let body = Rect::new(0.0, 0.0, 900.0, 600.0);
        layout.drag_divider(0, 200.0, 100.0, body);
        layout.drag_divider(1, 400.0, 150.0, body);
        layout.zoomed = Some(2);

        layout.equalize();
        assert_eq!(layout.zoomed, None);
        let (rects, _) = layout.compute(body, &[1, 2, 3]);
        assert!((rects[0].unwrap().w - 449.0).abs() <= 2.0);
        assert!((rects[1].unwrap().h - rects[2].unwrap().h).abs() <= 2.0);

        assert!(layout.swap_panes(1, 3));
        assert!(!layout.swap_panes(1, 999));
        let (swapped, _) = layout.compute(body, &[1, 2, 3]);
        assert!(swapped[2].unwrap().x < swapped[0].unwrap().x);
    }

    #[test]
    fn equalize_balances_three_and_four_same_axis_panes() {
        let mut h3 = TabLayout::single(1);
        h3.split_pane(1, 2, SplitAxis::Horizontal);
        h3.split_pane(2, 3, SplitAxis::Horizontal);
        h3.equalize();
        let (rects, _) = h3.compute(Rect::new(0.0, 0.0, 900.0, 600.0), &[1, 2, 3]);
        let w0 = rects[0].unwrap().w;
        let w1 = rects[1].unwrap().w;
        let w2 = rects[2].unwrap().w;
        assert!(
            (w0 - w1).abs() <= DIVIDER && (w1 - w2).abs() <= DIVIDER,
            "w=({w0}, {w1}, {w2})"
        );

        let mut h4 = TabLayout::single(1);
        h4.split_pane(1, 2, SplitAxis::Horizontal);
        h4.split_pane(2, 3, SplitAxis::Horizontal);
        h4.split_pane(3, 4, SplitAxis::Horizontal);
        h4.equalize();
        let (rects4, _) = h4.compute(Rect::new(0.0, 0.0, 1000.0, 600.0), &[1, 2, 3, 4]);
        let ws: Vec<f32> = rects4.iter().map(|r| r.unwrap().w).collect();
        for pair in ws.windows(2) {
            assert!((pair[0] - pair[1]).abs() <= DIVIDER, "ws={ws:?}");
        }

        let mut v3 = TabLayout::single(1);
        v3.split_pane(1, 2, SplitAxis::Vertical);
        v3.split_pane(2, 3, SplitAxis::Vertical);
        v3.equalize();
        let (vrects, _) = v3.compute(Rect::new(0.0, 0.0, 900.0, 600.0), &[1, 2, 3]);
        let h0 = vrects[0].unwrap().h;
        let h1 = vrects[1].unwrap().h;
        let h2 = vrects[2].unwrap().h;
        assert!(
            (h0 - h1).abs() <= DIVIDER && (h1 - h2).abs() <= DIVIDER,
            "h=({h0}, {h1}, {h2})"
        );
    }

    #[test]
    fn resize_pane_adjusts_innermost_matching_axis() {
        let mut layout = TabLayout::single(1);
        layout.split_pane(1, 2, SplitAxis::Horizontal);
        layout.split_pane(2, 3, SplitAxis::Horizontal);
        let body = Rect::new(0.0, 0.0, 1000.0, 600.0);

        assert!(layout.resize_pane(3, SplitAxis::Horizontal, -0.1));
        let (rects, _) = layout.compute(body, &[1, 2, 3]);
        // 最外层 (1 | 2,3) 保持同轴自动均分的 1/3 宽度，内层 (2 | 3) 比例收窄。
        let expected_w0 = (1000.0 - DIVIDER) / 3.0;
        assert!((rects[0].unwrap().w - expected_w0).abs() <= 2.0);
        assert!(rects[1].unwrap().w < rects[2].unwrap().w);
        assert!(!layout.resize_pane(3, SplitAxis::Vertical, 0.05));

        layout.zoomed = Some(3);
        assert!(!layout.resize_pane(3, SplitAxis::Horizontal, 0.05));
    }
}
