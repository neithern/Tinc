//! 窗格几何布局、网格尺寸同步、鼠标命中换算与矩形/流式选区提取。

use super::*;

/// 滚动停止或鼠标离开滚动条后，滚动条保持完全显示的时长（对齐 Winc `SCROLLBAR_HOLD`）。
pub(crate) const SCROLLBAR_HOLD: Duration = Duration::from_millis(800);
/// 滚动条淡入时长（对齐 Winc `SCROLLBAR_SHOW`）。
pub(crate) const SCROLLBAR_SHOW: Duration = Duration::from_millis(150);
/// 滚动条淡出时长（对齐 Winc `SCROLLBAR_HIDE`）。
pub(crate) const SCROLLBAR_HIDE: Duration = Duration::from_millis(300);
/// 鼠标悬停或按住滚动条时，滑块平滑加宽与颜色加深的过渡时长（对齐 Winc `SCROLLBAR_HEAT`）。
pub(crate) const SCROLLBAR_HEAT: Duration = Duration::from_millis(150);

/// 窗口内可交互（自动隐藏、悬停变粗、按住拖动）的滚动条目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollbarTarget {
    /// 终端窗格回滚条（按窗格 ID 区分多窗格分屏）。
    Terminal(u16),
    /// 设置页正文滚动条。
    Settings,
    /// 左侧 Agent 边栏列表滚动条。
    AgentPanel,
    /// 确认/更新日志弹窗正文滚动条。
    Confirm,
    /// 命令面板结果列表滚动条。
    CommandPalette,
}

/// 单帧内登记的一条可见滚动条几何信息（供命中测试、悬停加宽与拖动换算共用）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollbarTrack {
    pub target: ScrollbarTarget,
    /// 轨道矩形（竖直，宽为平时滑块宽度）。
    pub track: Rect,
    /// 命中热区（靠右边缘 `winc_theme::SCROLLBAR_HIT` 宽，确保悬停/按住变粗后仍在热区内）。
    pub hit: Rect,
    /// 当前滑块矩形（未加宽前的平时矩形）。
    pub thumb: Rect,
    /// 最大可滚动偏移（逻辑像素或行号，供拖动换算）。
    pub max_scroll: f32,
}

#[derive(Debug, Clone, Copy)]
struct ScalarTween {
    from: f32,
    to: f32,
    at: Instant,
    dur: Duration,
}

impl ScalarTween {
    fn settled(val: f32) -> Self {
        Self {
            from: val,
            to: val,
            at: Instant::now(),
            dur: Duration::ZERO,
        }
    }

    fn value(self, animations: bool) -> f32 {
        if !animations || self.dur.is_zero() {
            return self.to;
        }
        let t = (self.at.elapsed().as_secs_f32() / self.dur.as_secs_f32()).clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * smooth
    }

    fn running(self) -> bool {
        if self.dur.is_zero() || (self.to - self.from).abs() <= 0.001 {
            return false;
        }
        self.at.elapsed() < self.dur + Duration::from_millis(20)
    }

    fn retarget(&mut self, to: f32, dur: Duration, animations: bool, now: Instant) {
        if (self.to - to).abs() < 0.001 {
            return;
        }
        let cur = self.value(animations);
        *self = Self {
            from: if animations { cur } else { to },
            to,
            at: now,
            dur: if animations { dur } else { Duration::ZERO },
        };
    }
}

#[derive(Debug, Clone, Copy)]
struct RevealState {
    seen_scroll: Option<f32>,
    held: bool,
    since: Option<Instant>,
    opacity: ScalarTween,
    heat: ScalarTween,
}

impl Default for RevealState {
    fn default() -> Self {
        Self {
            seen_scroll: None,
            held: false,
            since: None,
            opacity: ScalarTween::settled(0.0),
            heat: ScalarTween::settled(0.0),
        }
    }
}

/// 窗口内所有滚动条的每帧轨道登记、自动隐藏与悬停/拖动平滑过渡状态（对齐 Winc `editor/scrollbar.rs` 与 `cfe7a901f`）。
#[derive(Debug, Default)]
pub(crate) struct ScrollbarUiState {
    tracks: std::cell::RefCell<Vec<ScrollbarTrack>>,
    pub hovered: Option<ScrollbarTarget>,
    reveals: std::cell::RefCell<Vec<(ScrollbarTarget, RevealState)>>,
}

impl ScrollbarUiState {
    /// 开始绘制新帧前清空上一帧轨道登记，并清理已完全隐藏且静止的旧条目。
    pub(crate) fn begin_frame(&mut self) {
        self.tracks.borrow_mut().clear();
        self.reveals.borrow_mut().retain(|(t, r)| {
            self.hovered == Some(*t)
                || r.held
                || r.since.is_some()
                || r.opacity.to > 0.0
                || r.opacity.running()
                || r.heat.to > 0.0
                || r.heat.running()
        });
    }

    /// 重置指定滚动条的自动隐藏记录（如弹窗/浮层重新打开时清除残留状态），`reveal` 为 true 时触发一次 800ms 初次浮现提示。
    pub(crate) fn reset_target(&mut self, target: ScrollbarTarget, reveal: bool, animations: bool) {
        if self.hovered == Some(target) {
            self.hovered = None;
        }
        let mut reveals = self.reveals.borrow_mut();
        reveals.retain(|(t, _)| *t != target);
        if reveal {
            let now = Instant::now();
            let mut st = RevealState {
                since: Some(now),
                ..RevealState::default()
            };
            st.opacity.retarget(1.0, SCROLLBAR_SHOW, animations, now);
            reveals.push((target, st));
        }
    }

    /// 登记本帧绘制的可见滚动条（使用 `RefCell` 以兼容只读 `&App` 渲染路径）。
    pub(crate) fn record(&self, slot: ScrollbarTrack) {
        self.tracks.borrow_mut().push(slot);
    }

    /// 局部重绘帧中原地更新指定滚动条滑块几何与最大滚动量（不清空也不追加，零堆分配）。
    pub(crate) fn update_thumb(&self, target: ScrollbarTarget, thumb: Rect, max_scroll: f32) {
        if let Some(slot) = self
            .tracks
            .borrow_mut()
            .iter_mut()
            .rev()
            .find(|slot| slot.target == target)
        {
            slot.thumb = thumb;
            slot.max_scroll = max_scroll;
        }
    }

    /// 只读查询指定滚动条当前视觉 `(opacity, heat, animating)`，不修改内部保持计时。
    pub(crate) fn peek_state(&self, target: ScrollbarTarget, animations: bool) -> (f32, f32, bool) {
        let reveals = self.reveals.borrow();
        let Some((_, st)) = reveals.iter().find(|(t, _)| *t == target) else {
            return (0.0, 0.0, false);
        };
        let animating = animations && (st.opacity.running() || st.heat.running());
        (
            st.opacity.value(animations),
            st.heat.value(animations),
            animating,
        )
    }

    /// 收集当前所有处于淡入/淡出或悬停加宽过渡中的滚动条最小局部脏区矩形；
    /// 任一动画目标缺少已登记轨道或超过 3 槽位时返回 `None`（由调用方回退整帧）。
    pub(crate) fn active_animation_damage_rects(&self) -> Option<super::frame_damage::DamageRects> {
        let reveals = self.reveals.borrow();
        let tracks = self.tracks.borrow();
        let mut out = super::frame_damage::FrameDamage::None;
        for (target, r) in reveals.iter() {
            if !(r.opacity.running() || r.heat.running()) {
                continue;
            }
            let slot = tracks.iter().rev().find(|s| s.target == *target)?;
            out.add_rect(scrollbar_thumb_damage_rect(slot.track, slot.thumb));
        }
        match out {
            super::frame_damage::FrameDamage::Partial(rects) => Some(rects),
            _ => None,
        }
    }

    /// 命中测试满足 `filter` 的滚动条热区（逆序匹配，顶层浮层优先）。
    pub(crate) fn hit_at(
        &self,
        x: f32,
        y: f32,
        filter: impl Fn(ScrollbarTarget) -> bool,
    ) -> Option<ScrollbarTrack> {
        self.tracks
            .borrow()
            .iter()
            .rev()
            .copied()
            .find(|slot| filter(slot.target) && slot.hit.contains(x, y))
    }

    /// 按目标查找本帧登记的滚动条轨道信息。
    pub(crate) fn find(&self, target: ScrollbarTarget) -> Option<ScrollbarTrack> {
        self.tracks
            .borrow()
            .iter()
            .rev()
            .copied()
            .find(|slot| slot.target == target)
    }

    /// 计算并返回指定滚动条当前帧的 `(opacity, heat)`：
    /// 平时自动隐藏；滚动、悬停或拖动时 150ms 淡入并保持 800ms，之后 300ms 淡出；
    /// 悬停或拖动时 `heat` 在 150ms 内平滑过渡到 `1.0`。
    pub(crate) fn look(
        &self,
        target: ScrollbarTarget,
        scroll: f32,
        dragged: Option<ScrollbarTarget>,
        animations: bool,
    ) -> (f32, f32) {
        let now = Instant::now();
        let held = dragged == Some(target) || self.hovered == Some(target);
        let mut reveals = self.reveals.borrow_mut();
        let state = if let Some((_, st)) = reveals.iter_mut().find(|(t, _)| *t == target) {
            st
        } else {
            reveals.push((target, RevealState::default()));
            &mut reveals.last_mut().expect("just pushed").1
        };

        let scrolled = state
            .seen_scroll
            .is_some_and(|prev| (prev - scroll).abs() > 0.01);
        if scrolled || (state.held && !held) {
            state.since = Some(now);
        }
        state.seen_scroll = Some(scroll);
        state.held = held;

        let hold_active = state
            .since
            .is_some_and(|s| now < s + SCROLLBAR_HOLD);
        if !hold_active && !held {
            state.since = None;
        }
        let visible = held || hold_active;
        state.opacity.retarget(
            if visible { 1.0 } else { 0.0 },
            if visible { SCROLLBAR_SHOW } else { SCROLLBAR_HIDE },
            animations,
            now,
        );
        state.heat.retarget(
            if held { 1.0 } else { 0.0 },
            SCROLLBAR_HEAT,
            animations,
            now,
        );
        (state.opacity.value(animations), state.heat.value(animations))
    }

    /// 主动更新指定滚动条的热度与显示状态（在鼠标移入/移出/松开时即时触发过渡）。
    pub(crate) fn set_hot(&mut self, target: ScrollbarTarget, hot: bool, animations: bool) {
        let now = Instant::now();
        let mut reveals = self.reveals.borrow_mut();
        let state = if let Some((_, st)) = reveals.iter_mut().find(|(t, _)| *t == target) {
            st
        } else {
            reveals.push((target, RevealState::default()));
            &mut reveals.last_mut().expect("just pushed").1
        };
        if state.held && !hot {
            state.since = Some(now);
        }
        state.held = hot;
        if hot {
            state.opacity.retarget(1.0, SCROLLBAR_SHOW, animations, now);
        }
        state
            .heat
            .retarget(if hot { 1.0 } else { 0.0 }, SCROLLBAR_HEAT, animations, now);
    }

    /// 清理所有已到期的非悬停保持计时（避免切走标签或关闭浮层后 `next_hold_wake` 持续小于 `now` 造成空转），
    /// 并立即启动对应目标的淡出过渡；有任意滚动条到期需要淡出时返回 `true`。
    pub(crate) fn expire_holds(&self, now: Instant, animations: bool) -> bool {
        let mut expired = false;
        for (_, r) in self.reveals.borrow_mut().iter_mut() {
            if !r.held
                && let Some(s) = r.since
                && now >= s + SCROLLBAR_HOLD
            {
                r.since = None;
                r.opacity.retarget(0.0, SCROLLBAR_HIDE, animations, now);
                expired = true;
            }
        }
        expired
    }

    /// 返回最早需要唤醒启动淡出的滚动条保持截止时刻（供 `next_wake` 零轮询调度）。
    pub(crate) fn next_hold_wake(&self) -> Option<Instant> {
        self.reveals
            .borrow()
            .iter()
            .filter_map(|(_, r)| (!r.held).then_some(r.since).flatten().map(|s| s + SCROLLBAR_HOLD))
            .min()
    }

    /// 是否存在尚未落稳的滚动条淡入淡出或加粗/缩回过渡动画。
    pub(crate) fn has_active_animation(&self) -> bool {
        self.reveals
            .borrow()
            .iter()
            .any(|(_, r)| r.opacity.running() || r.heat.running())
    }
}

/// 计算单个滚动条滑块在最大悬停/拖动加宽态下含抗锯齿外扩的局部重绘矩形（供动画局部脏区与 `scroll_blit` 共用）。
pub(crate) fn scrollbar_thumb_damage_rect(track: Rect, thumb: Rect) -> Rect {
    let grow = winc_theme::SCROLLBAR_THUMB_ACTIVE - winc_theme::SCROLLBAR_THUMB;
    Rect::new(
        track.x - grow - 2.0,
        (thumb.y - 2.0).max(track.y - 2.0),
        track.w + grow + 4.0,
        (thumb.h + 4.0).min(track.h + 4.0),
    )
}

/// 根据轨道矩形、当前滚动比例 `frac`（`0.0..=1.0`）与可视占比 `visible_ratio` 计算滚动条滑块矩形。
pub(crate) fn scrollbar_thumb_rect(
    track: Rect,
    frac: f32,
    visible_ratio: f32,
    min_thumb: f32,
) -> Rect {
    let thumb_h = (visible_ratio * track.h).clamp(min_thumb.min(track.h), track.h);
    let thumb_y = track.y + frac.clamp(0.0, 1.0) * (track.h - thumb_h);
    Rect::new(track.x, thumb_y, track.w, thumb_h)
}

/// 计算按下滚动条时抓取点到滑块顶部的偏移（点在滑块外时抓滑块中点，对齐 Winc `scrollbar_grab`）。
pub(crate) fn scrollbar_grab(y: f32, thumb: Rect) -> f32 {
    if y >= thumb.y && y <= thumb.bottom() {
        y - thumb.y
    } else {
        thumb.h * 0.5
    }
}

/// 将拖动时的鼠标纵坐标 `y` 与抓取偏移 `grab` 换算为轨道上的滚动比例（`0.0..=1.0`）。
pub(crate) fn scrollbar_frac_from_y(track: Rect, thumb_h: f32, y: f32, grab: f32) -> f32 {
    let travel = (track.h - thumb_h).max(0.0);
    if travel <= 0.5 {
        return 0.0;
    }
    ((y - grab - track.y) / travel).clamp(0.0, 1.0)
}

/// 终端窗格当前的有效选区边界（区分矩形列选与普通行选）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TermSelectionBounds {
    Rect {
        top: u64,
        bottom: u64,
        left: usize,
        right: usize,
    },
    Range(Point, Point),
}

impl TincApp {
    /// 若指定窗格当前处于矩形（列）选择状态，返回 `(起始行, 结束行, 起始列, 结束列)`。
    pub(crate) fn rect_selection_bounds(&self, tab: &TermTab) -> Option<(u64, u64, usize, usize)> {
        if self.pointer.rect_select != Some(tab.id) {
            return None;
        }
        let sel = tab.selection?;
        let (l0, l1) = if sel.anchor.line <= sel.head.line {
            (sel.anchor.line, sel.head.line)
        } else {
            (sel.head.line, sel.anchor.line)
        };
        let (c0, c1) = if sel.anchor.col <= sel.head.col {
            (sel.anchor.col, sel.head.col)
        } else {
            (sel.head.col, sel.anchor.col)
        };
        (c0 < c1).then_some((l0, l1, c0, c1))
    }

    /// 返回指定窗格当前的统一选区边界（优先矩形列选，其次普通行选）。
    pub(crate) fn selection_bounds(&self, tab: &TermTab) -> Option<TermSelectionBounds> {
        if let Some((top, bottom, left, right)) = self.rect_selection_bounds(tab) {
            Some(TermSelectionBounds::Rect {
                top,
                bottom,
                left,
                right,
            })
        } else {
            tab.selection_range()
                .map(|(from, to)| TermSelectionBounds::Range(from, to))
        }
    }

    /// 判断指定窗格当前是否存在非空选区（矩形或普通）。
    pub(crate) fn has_selection_for(&self, tab: &TermTab) -> bool {
        self.selection_bounds(tab).is_some()
    }

    /// 提取指定窗格的选中文本（矩形选择按行截断尾部空格并以换行拼接）。
    pub(super) fn selected_text_for(
        &self,
        tab: &TermTab,
        lossy: bool,
    ) -> Result<Option<String>, (u64, u64)> {
        if let Some((l0, l1, c0, c1)) = self.rect_selection_bounds(tab) {
            let start = l0.max(tab.history.0);
            if start > l1 {
                return Ok(None);
            }
            if !lossy {
                let mut missing = (start..=l1).filter(|&l| tab.line(l).is_none());
                if let Some(first) = missing.next() {
                    let last = missing.next_back().unwrap_or(first);
                    return Err((first, last + 1));
                }
            }
            let mut out = String::new();
            for l in start..=l1 {
                if l > start {
                    out.push('\n');
                }
                if let Some(line) = tab.line(l) {
                    out.push_str(terminal::cells_text(line, c0, c1).trim_end_matches(' '));
                }
            }
            return Ok(Some(out));
        }
        if lossy {
            Ok(tab.selected_text_lossy())
        } else {
            tab.selected_text()
        }
    }


    /// 窗口模式下 macOS 红绿灯右沿（全屏或非 macOS 为 `0.0`）。
    pub(crate) fn traffic_lights_right(&self) -> f32 {
        let fullscreen = self
            .window_host.window
            .as_ref()
            .is_some_and(|w| w.fullscreen().is_some());
        #[cfg(target_os = "macos")]
        if !fullscreen {
            match &self.window_host.platform_state.traffic_lights {
                Some(lights) if lights.windowed() => lights.end(),
                Some(_) => 0.0,
                None => crate::theme::TRAFFIC_LIGHTS_END,
            }
        } else {
            0.0
        }
        #[cfg(not(target_os = "macos"))]
        if !fullscreen {
            let left_count = self.window_host.platform_state.window_controls.left.len();
            if left_count > 0 {
                ISLAND_MARGIN
                    + 6.0
                    + crate::linux_chrome::WindowControls::group_width(left_count)
            } else {
                0.0
            }
        } else {
            0.0
        }
    }

    /// 返回岛屿卡片 `card` 四角的圆角半径（顺序：左上、右上、右下、左下）。
    /// 贴近系统窗口圆角的外角自动做同心圆角，其余角使用 `RADIUS_ISLAND`（对齐 Winc `island_corners`）。
    pub(crate) fn island_corners(&self, card: Rect) -> [f32; 4] {
        const MIN_CONCENTRIC: f32 = 0.5;
        let zoom = self.ui_zoom_factor();
        let (w, h) = self.window_host.window_geometry.window_size;
        let left = card.x;
        let top = card.y;
        let right = w - card.right();
        let bottom = h - card.bottom();
        let corner = |outer: f32, dx: f32, dy: f32| {
            let outer = outer / zoom;
            let near = |gap: f32| (-0.5..outer).contains(&gap);
            if outer > 0.0 && near(dx) && near(dy) {
                (outer - dx.max(dy).max(0.0)).max(outer * MIN_CONCENTRIC)
            } else {
                crate::theme::RADIUS_ISLAND
            }
        };
        let [tl, tr, br, bl] = self.window_host.window_geometry.corner_radii;
        [
            corner(tl, left, top),
            corner(tr, right, top),
            corner(br, right, bottom),
            corner(bl, left, bottom),
        ]
    }

    /// 右侧主区域（顶栏标签卡片与终端区）的 `(x, width)`，与左侧 Agent 卡片之间留 `ISLAND_GAP`。
    pub(crate) fn main_column_x_w(&self) -> (f32, f32) {
        let m = ISLAND_MARGIN;
        let visible_w = self.agent_sidebar_visible_w();
        let main_x = (visible_w + crate::theme::ISLAND_GAP / 2.0).max(m);
        let main_w = (self.window_host.window_geometry.window_size.0 - m - main_x).max(0.0);
        (main_x, main_w)
    }

    /// 顶栏区域矩形（直接铺在窗口 `frame_bg` 上，不包独立背景卡片）。
    pub(crate) fn header_rect(&self) -> Rect {
        let (main_x, main_w) = self.main_column_x_w();
        Rect::new(main_x, ISLAND_MARGIN, main_w, TOP_BAR)
    }

    /// 左侧 Agent 总览边栏岛屿卡片矩形（收起且动画结束时为 `None`）。
    pub(crate) fn agent_sidebar_card_rect(&self) -> Option<Rect> {
        let visible_w = self.agent_sidebar_visible_w();
        if visible_w <= 0.0 {
            return None;
        }
        let m = ISLAND_MARGIN;
        let full_w = self.agent_sidebar_full_w();
        let side_x = visible_w - full_w;
        let w = (full_w - m - crate::theme::ISLAND_GAP / 2.0).max(0.0);
        let h = (self.window_host.window_geometry.window_size.1 - 2.0 * m).max(0.0);
        Some(Rect::new(side_x + m, m, w, h))
    }

    /// 顶栏边栏开关按钮矩形：
    /// - Agent 面板收起时停在红绿灯右侧（参考 Winc `layout.rs` 的 `sidebar_button`）；
    /// - Agent 面板展开时移至左侧 Agent 卡片顶栏右侧（距离卡片右边缘 8px）。
    pub(crate) fn sidebar_button_rect(&self) -> Rect {
        use crate::theme::{BUTTON, LEFT_BUTTONS_GAP};
        let lights_end = self.traffic_lights_right();
        let collapsed_x = if lights_end > 0.0 {
            lights_end + LEFT_BUTTONS_GAP - (BUTTON - crate::icons::SIDEBAR_WIDTH) / 2.0
        } else {
            ISLAND_MARGIN + 8.0
        };
        let x = if let Some(card) = self.agent_sidebar_card_rect() {
            (card.right() - 8.0 - BUTTON).max(collapsed_x)
        } else {
            collapsed_x
        };
        Rect::new(x, ISLAND_MARGIN + (TOP_BAR - BUTTON) / 2.0, BUTTON, BUTTON)
    }

    /// 左侧 Agent 总览边栏当前展开比例 `0.0..=1.0`（含平滑滑动动画）。
    pub(crate) fn agent_sidebar_shown(&self) -> f32 {
        let target = if self.tabs_state.agent_panel.open { 1.0 } else { 0.0 };
        let Some((from, started)) = self.tabs_state.agent_panel.motion else {
            return target;
        };
        if !self.animations_enabled() {
            return target;
        }
        let t = (started.elapsed().as_secs_f32() / agent_panel::SIDEBAR_ANIM.as_secs_f32())
            .clamp(0.0, 1.0);
        // ease-out cubic，对齐 Winc 面板滑动手感。
        let eased = 1.0 - (1.0 - t).powi(3);
        (from + (target - from) * eased).clamp(0.0, 1.0)
    }

    /// 左侧 Agent 总览边栏最小宽度（macOS 窗口模式下至少容下红绿灯与顶栏两个按钮，避免裁切）。
    pub(crate) fn agent_sidebar_min_w(&self) -> f32 {
        use crate::theme::{BUTTON, LEFT_BUTTONS_GAP, MIN_PANEL_WIDTH, TAB_GAP};
        let lights_end = self.traffic_lights_right();
        if lights_end > 0.0 {
            let top_controls = lights_end + LEFT_BUTTONS_GAP + 2.0 * BUTTON + TAB_GAP + 8.0;
            MIN_PANEL_WIDTH.max(top_controls.ceil())
        } else {
            MIN_PANEL_WIDTH
        }
    }

    /// 左侧 Agent 总览边栏展开时的目标宽度（受窗口最小终端宽度约束）。
    pub(crate) fn agent_sidebar_full_w(&self) -> f32 {
        let min_w = self.agent_sidebar_min_w();
        let max_w = (self.window_host.window_geometry.window_size.0 - 320.0).max(min_w);
        self.tabs_state.agent_panel.width.clamp(min_w, max_w).round()
    }

    /// 左侧 Agent 总览边栏当前实际占据的可见宽度（逻辑像素）。
    pub(crate) fn agent_sidebar_visible_w(&self) -> f32 {
        let shown = self.agent_sidebar_shown();
        if shown <= 0.001 {
            return 0.0;
        }
        (self.agent_sidebar_full_w() * shown).round()
    }

    /// 左侧 Agent 总览边栏当前可视裁剪矩形（关闭且动画结束时为 `None`）。
    pub(crate) fn agent_sidebar_rect(&self) -> Option<Rect> {
        let visible_w = self.agent_sidebar_visible_w();
        if visible_w <= 0.0 {
            return None;
        }
        Some(Rect::new(0.0, 0.0, visible_w, self.window_host.window_geometry.window_size.1.max(0.0)))
    }

    /// 左侧 Agent 总览边栏右边缘分隔线拖拽热区（6px 宽，位于侧栏卡片与主区域卡片之间的 `ISLAND_GAP` 中）。
    pub(crate) fn agent_sidebar_splitter(&self) -> Option<Rect> {
        if !self.tabs_state.agent_panel.open || self.agent_sidebar_shown() < 0.99 {
            return None;
        }
        let visible_w = self.agent_sidebar_visible_w();
        Some(Rect::new(
            (visible_w - 3.0).max(0.0),
            ISLAND_MARGIN,
            6.0,
            (self.window_host.window_geometry.window_size.1 - 2.0 * ISLAND_MARGIN).max(0.0),
        ))
    }

    /// 判断窗口坐标是否落在左侧 Agent 总览边栏（含右边缘拖动手柄与越界展开的窗格小网格浮层）区域内。
    pub(crate) fn in_agent_sidebar(&self, x: f32, y: f32) -> bool {
        self.agent_sidebar_rect().is_some_and(|r| r.contains(x, y))
            || self.agent_sidebar_splitter().is_some_and(|r| r.contains(x, y))
            || matches!(
                self.tabs_state.agent_panel.hit_at(x, y),
                Some(
                    agent_panel::AgentPanelHit::PaneCell(_)
                        | agent_panel::AgentPanelHit::PaneCellApprove(_)
                        | agent_panel::AgentPanelHit::Popover(_)
                )
            )
    }

    /// 最低对比度保护设置值。
    pub(crate) fn terminal_contrast(&self) -> f32 {
        self.config
            .terminal_minimum_contrast
            .unwrap_or(MINIMUM_CONTRAST)
    }

    /// 当前悬停或拖动中的拆分分隔线序号。
    pub(crate) fn active_split(&self) -> Option<usize> {
        match self.pointer.drag {
            Drag::Split(i) => Some(i),
            _ => self.tabs_state.header_state.hover_state.hover_split,
        }
    }

    pub(crate) fn body_rect(&self) -> Rect {
        let (main_x, main_w) = self.main_column_x_w();
        let top = HEADER_HEIGHT;
        Rect::new(
            main_x,
            top,
            main_w,
            (self.window_host.window_geometry.window_size.1 - ISLAND_MARGIN - top).max(0.0),
        )
    }

    /// 计算指定标签各窗格的可选矩形与所有可交互分隔线（放大模式下隐藏窗格为 `None`）。
    fn pane_layout_for(&self, index: usize, tab: &TermTab) -> (Vec<Option<Rect>>, Vec<SplitDivider>) {
        let body = self.body_rect();
        let pane_order: Vec<u16> = tab.split_order().into_iter().map(|p| p.id).collect();
        if let Some(layout) = self.tabs_state.split_layouts.get(index) {
            layout.compute(body, &pane_order)
        } else {
            let shares: Vec<(u16, f32)> = pane_order.iter().map(|&id| (id, 1.0)).collect();
            TabLayout::from_horizontal_panes(&shares).compute(body, &pane_order)
        }
    }

    /// 计算第 `index` 个标签各窗格的可选矩形（放大模式下隐藏窗格为 `None`）。
    pub(crate) fn pane_rects_opt(&self, index: usize, tab: &TermTab) -> Vec<Option<Rect>> {
        self.pane_layout_for(index, tab).0
    }

    /// 计算当前活动标签各窗格的可选矩形与所有可交互分隔线。
    pub(crate) fn active_pane_layout(&self) -> (Vec<Option<Rect>>, Vec<SplitDivider>) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return (Vec::new(), Vec::new());
        };
        self.pane_layout_for(self.tabs_state.active, tab)
    }

    /// 吸顶命令行条的位置（紧贴窗格顶部，与 Winc `terminal_sticky_band` 一致）。
    pub(crate) fn sticky_band_for(&self, card: Rect) -> Rect {
        let lh = self.theme_state.fonts.terminal_line_height;
        Rect::new(card.x, card.y, card.w, f32::from(self.prefs_state.prefs.terminal_padding) + lh)
    }

    /// 当前活动标签中指定窗格的可见卡片矩形（未显示或被放大隐藏时返回 `None`）。
    pub(crate) fn pane_rect_by_id(&self, id: u16) -> Option<Rect> {
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let idx = tab.pane_index(id)?;
        self.pane_rects_opt(self.tabs_state.active, tab).get(idx).copied().flatten()
    }

    /// 目标窗格右上角查找条位置。
    pub(crate) fn find_bar_rect(&self) -> Option<Rect> {
        let find = self.tabs_state.search_state.find.as_ref()?;
        let card = self.pane_rect_by_id(find.tab)?;
        let w = FIND_W.min((card.w - 24.0).max(0.0));
        if w < 140.0 {
            return None;
        }
        Some(Rect::new(
            card.right() - 12.0 - w,
            card.y + 6.0,
            w,
            TAB_HEIGHT + 4.0,
        ))
    }

    /// 窗格右侧滚动条的 `(轨道矩形, 滑块矩形)`（无回滚历史时返回 `None`，宽度对齐 Winc `SCROLLBAR_THUMB`）。
    pub(crate) fn scrollbar_thumb_for(&self, tab: &TermTab, card: Rect) -> Option<(Rect, Rect)> {
        let max_scroll = tab.max_scroll();
        if max_scroll == 0 {
            return None;
        }
        let view = self.grid_rect_for(card);
        let total = (max_scroll + tab.grid_rows()) as f32;
        let w = winc_theme::SCROLLBAR_THUMB;
        let track = Rect::new(
            card.right() - w - winc_theme::SCROLLBAR_INSET,
            view.y,
            w,
            view.h,
        );
        let frac = 1.0 - (tab.scroll as f32 / max_scroll as f32).clamp(0.0, 1.0);
        let thumb = scrollbar_thumb_rect(track, frac, tab.grid_rows() as f32 / total, 24.0);
        Some((track, thumb))
    }

    pub(super) fn split_dividers(&self) -> Vec<SplitDivider> {
        self.active_pane_layout().1
    }

    /// 返回窗口坐标 `(x, y)` 命中的活动标签内窗格与布局矩形（无匹配时为 `None`）。
    pub(super) fn pane_and_rect_at(&self, x: f32, y: f32) -> Option<(&TermTab, Rect)> {
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let (rects, _) = self.active_pane_layout();
        for (pane, rect) in tab.split_order().into_iter().zip(rects) {
            if let Some(r) = rect
                && r.contains(x, y)
            {
                return Some((pane, r));
            }
        }
        None
    }

    pub(super) fn split_at(&self, x: f32, y: f32) -> Option<usize> {
        self.split_dividers().iter().position(|div| {
            let r = div.rect;
            let hit = match div.axis {
                SplitAxis::Horizontal => {
                    Rect::new(r.x - SPLIT_GRIP, r.y, r.w + 2.0 * SPLIT_GRIP, r.h)
                }
                SplitAxis::Vertical => {
                    Rect::new(r.x, r.y - SPLIT_GRIP, r.w, r.h + 2.0 * SPLIT_GRIP)
                }
            };
            hit.contains(x, y)
        })
    }

    pub(super) fn drag_split(&mut self, index: usize, x: f32, y: f32) {
        let body = self.body_rect();
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        if layout.drag_divider(index, x, y, body) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    pub(super) fn reset_split(&mut self, index: usize) {
        let Some(layout) = self.tabs_state.split_layouts.get_mut(self.tabs_state.active) else {
            return;
        };
        if layout.reset_divider(index) {
            self.sync_terminal_sizes();
            self.mark_state_dirty();
            self.request_redraw();
        }
    }

    pub(super) fn active_pane_rect(&self) -> Rect {
        let body = self.body_rect();
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return body;
        };
        self.pane_rects_opt(self.tabs_state.active, tab)
            .get(tab.pane_at())
            .and_then(|r| *r)
            .unwrap_or(body)
    }

    pub(crate) fn grid_rect_for(&self, pane_rect: Rect) -> Rect {
        let pad = f32::from(self.prefs_state.prefs.terminal_padding);
        let left = GUTTER.max(pad);
        Rect::new(
            pane_rect.x + left,
            pane_rect.y + pad,
            (pane_rect.w - left - pad).max(0.0),
            (pane_rect.h - pad * 2.0).max(0.0),
        )
    }

    pub(super) fn grid_size_for(&self, rect: Rect) -> Size {
        let scale = self.window_host.renderer.as_ref().map_or(1.0, |r| r.scale());
        let grid = self.grid_rect_for(rect);
        let cols = (grid.w / self.theme_state.metrics.terminal_cell).floor().max(2.0);
        let rows = (grid.h / self.theme_state.fonts.terminal_line_height).floor().max(1.0);
        let width = (cols * self.theme_state.metrics.terminal_cell * scale)
            .round()
            .clamp(0.0, f32::from(u16::MAX)) as u16;
        let height = (rows * self.theme_state.fonts.terminal_line_height * scale)
            .round()
            .clamp(0.0, f32::from(u16::MAX)) as u16;
        Size {
            cols: cols.min(f32::from(u16::MAX)) as u16,
            rows: rows.min(f32::from(u16::MAX)) as u16,
            width,
            height,
        }
    }

    pub(super) fn default_grid_size(&self) -> Size {
        self.grid_size_for(self.body_rect())
    }

    /// 计算指定 `pane_id` 在所属标签分屏布局下的目标网格尺寸（未命中或放大隐藏时回退默认整窗尺寸）。
    pub(super) fn grid_size_for_pane(&self, pane_id: u16) -> Size {
        for (index, tab) in self.tabs_state.tabs.iter().enumerate() {
            if let Some(pos) = tab.pane_index(pane_id) {
                if let Some(Some(rect)) = self.pane_rects_opt(index, tab).get(pos).copied() {
                    return self.grid_size_for(rect);
                }
                break;
            }
        }
        self.default_grid_size()
    }

    pub(super) fn sync_terminal_sizes(&mut self) {
        if !self.window_host.flags.ready && !self.has_any_transport() {
            return;
        }
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let rects = self.pane_rects_opt(self.tabs_state.active, tab);
        let order: Vec<(u16, Size)> = tab
            .split_order()
            .into_iter()
            .enumerate()
            .filter_map(|(i, pane)| {
                let rect = rects.get(i).and_then(|r| *r)?;
                Some((pane.id, self.grid_size_for(rect)))
            })
            .collect();
        for (id, size) in order {
            let needs_resize = self.pane_by_id_mut(id).is_some_and(|pane| {
                pane.set_view_size(usize::from(size.rows), 0.0);
                if pane.size != size && pane.ended.is_none() {
                    pane.size = size;
                    true
                } else {
                    false
                }
            });
            if needs_resize {
                self.send_to_pane_transport(id, &ToHelper::Resize { tab: id, size });
            }
        }
    }

    /// 把窗口坐标 `(x, y)` 换算成当前前台窗格内的绝对行列 `Point`（按宽字符边界对齐）。
    pub(super) fn point_at(&self, x: f32, y: f32) -> Option<Point> {
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let grid = self.grid_rect_for(self.active_pane_rect());
        let lh = self.theme_state.fonts.terminal_line_height;
        let (first, cut) = tab.viewport();
        let origin = grid.y - cut * lh;
        let row_offset = ((y - origin) / lh).floor().max(0.0) as u64;
        let display_row = first + row_offset;
        let line = match tab.row_at(display_row) {
            Some(view_row) => view_row.line(tab),
            None => tab.history.1 + tab.rows.len().saturating_sub(1) as u64,
        };
        let at = ((x - grid.x) / self.theme_state.metrics.terminal_cell).max(0.0);
        let col = terminal::char_boundary(tab, line, at);
        Some(Point { line, col })
    }

    /// 把窗口坐标换算成鼠标所在分屏窗格的屏幕相对格 `(col, row)`（用于终端鼠标上报）。
    pub(super) fn screen_cell_at(&self, x: f32, y: f32) -> Option<(u16, u16)> {
        let (tab, pane_rect) = self.pane_and_rect_at(x, y)?;
        let grid = self.grid_rect_for(pane_rect);
        if !grid.contains(x, y) {
            return None;
        }
        let col = ((x - grid.x) / self.theme_state.metrics.terminal_cell)
            .floor()
            .clamp(0.0, f32::from(tab.size.cols.saturating_sub(1))) as u16;
        let row = ((y - grid.y) / self.theme_state.fonts.terminal_line_height)
            .floor()
            .clamp(0.0, f32::from(tab.size.rows.saturating_sub(1))) as u16;
        Some((col, row))
    }

    /// 检测鼠标是否在当前前台窗格的命令块色带或折叠行上，返回块下标。
    pub(super) fn band_at(&self, x: f32, y: f32) -> Option<usize> {
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let pane_rect = self.active_pane_rect();
        if !pane_rect.contains(x, y) {
            return None;
        }
        let grid = self.grid_rect_for(pane_rect);
        let lh = self.theme_state.fonts.terminal_line_height;
        let (first, cut) = tab.viewport();
        let origin = grid.y - cut * lh;
        if y < grid.y || y >= grid.bottom() {
            return None;
        }
        let row_offset = ((y - origin) / lh).floor().max(0.0) as u64;
        let view_row = tab.row_at(first + row_offset)?;
        match view_row {
            ViewRow::Fold(block, _) => Some(block),
            ViewRow::Line(line) if x < grid.x => tab
                .block_at(line)
                .filter(|&idx| tab.blocks.get(idx).is_some_and(|b| b.output.is_some())),
            ViewRow::Line(_) => None,
        }
    }

    /// 检测鼠标是否在吸顶命令行上。
    pub(super) fn sticky_at(&self, x: f32, y: f32) -> bool {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return false;
        };
        if tab.sticky().is_none() {
            return false;
        }
        let pane_rect = self.active_pane_rect();
        self.sticky_band_for(pane_rect).contains(x, y)
    }

}

#[cfg(test)]
mod scrollbar_tests {
    use super::*;

    #[test]
    fn scrollbar_grab_preserves_inside_offset_and_centers_outside() {
        let thumb = Rect::new(93.0, 40.0, 6.0, 30.0);
        assert!((scrollbar_grab(52.0, thumb) - 12.0).abs() < 0.01);
        assert!((scrollbar_grab(10.0, thumb) - 15.0).abs() < 0.01);
        assert!((scrollbar_grab(95.0, thumb) - 15.0).abs() < 0.01);
    }

    #[test]
    fn scrollbar_frac_maps_endpoints_and_clamps() {
        let track = Rect::new(93.0, 20.0, 6.0, 100.0);
        assert_eq!(scrollbar_frac_from_y(track, 20.0, 25.0, 5.0), 0.0);
        assert_eq!(scrollbar_frac_from_y(track, 20.0, 65.0, 5.0), 0.5);
        assert_eq!(scrollbar_frac_from_y(track, 20.0, 105.0, 5.0), 1.0);
        assert_eq!(scrollbar_frac_from_y(track, 20.0, -50.0, 5.0), 0.0);
        assert_eq!(scrollbar_frac_from_y(track, 20.0, 500.0, 5.0), 1.0);
    }

    #[test]
    fn scrollbar_ui_state_records_hits_and_tracks_auto_hide_and_heat() {
        let mut state = ScrollbarUiState::default();
        let slot = ScrollbarTrack {
            target: ScrollbarTarget::Settings,
            track: Rect::new(93.0, 10.0, 6.0, 100.0),
            hit: Rect::new(88.0, 10.0, 12.0, 100.0),
            thumb: Rect::new(93.0, 10.0, 6.0, 24.0),
            max_scroll: 200.0,
        };
        state.record(slot);
        assert!(state.hit_at(90.0, 50.0, |t| t == ScrollbarTarget::Settings).is_some());
        assert!(state.hit_at(80.0, 50.0, |t| t == ScrollbarTarget::Settings).is_none());

        // 静止初次绘制自动隐藏；滚动后立即显现。
        assert_eq!(state.look(ScrollbarTarget::Settings, 0.0, None, false), (0.0, 0.0));
        assert_eq!(state.look(ScrollbarTarget::Settings, 24.0, None, false), (1.0, 0.0));

        // 悬停与拖动时同时保持可见并拉满热度。
        state.hovered = Some(ScrollbarTarget::Settings);
        assert_eq!(state.look(ScrollbarTarget::Settings, 24.0, None, false), (1.0, 1.0));
        state.hovered = None;
        assert_eq!(
            state.look(ScrollbarTarget::Settings, 24.0, Some(ScrollbarTarget::Settings), false),
            (1.0, 1.0)
        );
        // 结束后到期清理，防止未绘制目标的过期计时导致事件循环空转。
        assert_eq!(state.look(ScrollbarTarget::Settings, 24.0, None, false), (1.0, 0.0));
        let wake = state.next_hold_wake().expect("hold wake should be scheduled");
        assert!(state.expire_holds(wake, false));
        assert!(state.next_hold_wake().is_none());

        // 局部帧原地更新滑块位置且不清空已有轨道登记。
        let moved_thumb = Rect::new(93.0, 50.0, 6.0, 24.0);
        state.update_thumb(ScrollbarTarget::Settings, moved_thumb, 300.0);
        let updated = state.find(ScrollbarTarget::Settings).expect("track kept");
        assert_eq!(updated.thumb, moved_thumb);
        assert_eq!(updated.max_scroll, 300.0);

        // 启用动效悬停变粗时应能导出精确的局部脏区矩形。
        state.set_hot(ScrollbarTarget::Settings, true, true);
        let dmg = state
            .active_animation_damage_rects()
            .expect("animating scrollbar damage rect");
        assert_eq!(dmg.len(), 1);
        let r = dmg.as_slice()[0];
        assert!(r.x <= moved_thumb.x && r.right() >= moved_thumb.right());
        assert!(r.y <= moved_thumb.y && r.bottom() >= moved_thumb.bottom());
    }
}
