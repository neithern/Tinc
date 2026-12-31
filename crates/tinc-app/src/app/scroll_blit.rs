//! 终端窗格视口像素搬移（`Renderer::scroll_next_frame`）与局部行增量重绘规划器。
//!
//! 统一收口以下两类高频场景，共用同一套物理像素对齐与帧前视口锚点作差逻辑：
//! 1. **普通用户滚动**：触控板 / 滚轮 / 键盘翻页 / 拖动终端滚动条；
//! 2. **纯 PTY 滚屏与单行局部输入更新**：整行搬移或单行重绘，避免整窗刷新。
//!
//! 采用白名单失效策略：任何非滚屏/非纯单窗格 PTY 帧的 `request_redraw` 都会自动标记内容失效，
//! 宁可保守回退整帧，绝不产生残影或陈旧像素。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use cpui_render::Rect;
use winc_pty::protocol::Modes;

use super::frame_damage::{DamageRects, FrameDamage, union_rect};
use super::geometry::scrollbar_thumb_damage_rect;
use super::terminal::TermTab;
use super::{App, Focus};
use crate::theme::BUTTON_SMALL;

/// 吸顶命令行下方阴影扩散的纵向安全余量（逻辑像素：`blur = 6.0` + 抗锯齿余量）。
pub(crate) const STICKY_SHADOW_CLEARANCE: f32 = 8.0;
/// 窗格右上角浮动工具栏阴影与描边外扩余量（逻辑像素：`blur = 2.5, dy = 0.5` + 1px 描边）。
pub(crate) const TOOLBAR_SHADOW_PAD: f32 = 5.0;
/// 窗格浮动工具栏胶囊内边距与按钮间距（与 `view/terminal.rs` 共享同一套常量）。
pub(crate) const FLOATING_TOOLBAR_PAD: f32 = 2.0;
pub(crate) const FLOATING_TOOLBAR_GAP: f32 = 2.0;
/// 会话历史细竖条存在时窗格右侧需排除在像素搬移外的保留宽度（逻辑像素）。
const SESSION_RAIL_RIGHT_RESERVE: f32 = 28.0;
/// 滚动条未悬停（`heat == 0`）时，仅滚动条自身占据的右侧保留宽度（逻辑像素）。
const SCROLLBAR_IDLE_RIGHT_RESERVE: f32 = winc_theme::SCROLLBAR_THUMB + winc_theme::SCROLLBAR_INSET + 0.5;
/// 滚动条加宽（`heat > 0`）或内边距偏小时右侧需排除的保留宽度（逻辑像素）。
const SCROLLBAR_ACTIVE_RIGHT_RESERVE: f32 =
    winc_theme::SCROLLBAR_THUMB_ACTIVE + winc_theme::SCROLLBAR_INSET + 1.0;
/// 窗格圆角外缘抗锯齿与 1px 环境边框的安全内缩距离（逻辑像素）。
const CORNER_SAFE_MARGIN: f32 = 1.5;
/// 局部像素搬移允许的最大受损面积占窗口面积比（留出余量，严格低于 `cpui-render` 的 60%）。
const MAX_BLIT_DAMAGE_RATIO: f32 = 0.55;
/// 最多合并记录的独立脏行区间数量（超限时回退整帧）。
const MAX_DIRTY_LINE_RANGES: usize = 4;

/// 将逻辑坐标按 `scale` 对齐到最近物理像素再折算回逻辑像素。
#[inline]
pub(crate) fn snap_to_pixel(v: f32, scale: f32) -> f32 {
    if scale > 0.0 && scale.is_finite() {
        (v * scale).round() / scale
    } else {
        v.round()
    }
}

/// 判断逻辑长度/位移 `v` 在当前 `scale` 下是否为整物理像素（对齐 `cpui-render` 的 `1e-3` 容差）。
#[inline]
pub(crate) fn is_whole_pixel(v: f32, scale: f32) -> bool {
    if !(scale > 0.0 && scale.is_finite() && v.is_finite()) {
        return false;
    }
    let px = v * scale;
    (px - px.round()).abs() < 1e-3
}

/// 将矩形四边向内对齐到整物理像素，避免 `scroll_next_frame` 产生外缘 1px 残条占满 `Region` 槽位。
pub(crate) fn align_rect_inward(rect: Rect, scale: f32) -> Rect {
    if !(scale > 0.0 && scale.is_finite() && rect.w > 0.0 && rect.h > 0.0) {
        return Rect::new(rect.x, rect.y, 0.0, 0.0);
    }
    let x0 = (rect.x * scale).ceil();
    let y0 = (rect.y * scale).ceil();
    let x1 = (rect.right() * scale).floor();
    let y1 = (rect.bottom() * scale).floor();
    if x1 <= x0 || y1 <= y0 {
        return Rect::new(x0 / scale, y0 / scale, 0.0, 0.0);
    }
    Rect::new(x0 / scale, y0 / scale, (x1 - x0) / scale, (y1 - y0) / scale)
}

/// 检查矩形 `inner` 是否严格位于圆角卡片 `card`（四角半径 `corners`）内侧且距圆弧保留 `margin`。
pub(crate) fn rect_inside_rounded_corners(
    inner: Rect,
    card: Rect,
    corners: [f32; 4],
    margin: f32,
) -> bool {
    if inner.w <= 0.0 || inner.h <= 0.0 {
        return false;
    }
    let left = inner.x - card.x;
    let top = inner.y - card.y;
    let right = card.right() - inner.right();
    let bottom = card.bottom() - inner.bottom();
    if left < margin || top < margin || right < margin || bottom < margin {
        return false;
    }
    let corner_ok = |r: f32, dx: f32, dy: f32| {
        if r <= margin || dx >= r || dy >= r {
            return true;
        }
        let cx = r - dx;
        let cy = r - dy;
        let limit = (r - margin).max(0.0);
        cx * cx + cy * cy <= limit * limit
    };
    corner_ok(corners[0], left, top)
        && corner_ok(corners[1], right, top)
        && corner_ok(corners[2], right, bottom)
        && corner_ok(corners[3], left, bottom)
}

/// 计算窗格右上角浮动工具栏的基准矩形（供 `view/terminal.rs` 与 `scroll_blit.rs` 共用，保证零漂移）。
pub(crate) fn pane_toolbar_base_rect(card: Rect, item_count: usize, bar_y: f32) -> Rect {
    let btn = BUTTON_SMALL;
    let count = item_count as f32;
    let bar_w = count * btn
        + (count - 1.0).max(0.0) * FLOATING_TOOLBAR_GAP
        + 2.0 * FLOATING_TOOLBAR_PAD;
    let bar_h = btn + 2.0 * FLOATING_TOOLBAR_PAD;
    let bar_x = card.right() - 8.0 - bar_w;
    Rect::new(bar_x, bar_y, bar_w, bar_h)
}

/// 紧凑固定容量的有序不重叠绝对行号半开区间集合 `[start, end)`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LineRanges {
    ranges: [(u64, u64); MAX_DIRTY_LINE_RANGES],
    len: usize,
}

impl LineRanges {
    /// 插入 `[start, end)` 并与相邻/重叠区间合并；超出容量返回 `false`。
    pub(crate) fn add(&mut self, mut start: u64, mut end: u64) -> bool {
        if end <= start {
            return true;
        }
        let mut i = 0;
        while i < self.len {
            let (s, e) = self.ranges[i];
            if end < s {
                break;
            }
            if start <= e {
                start = start.min(s);
                end = end.max(e);
                self.ranges.copy_within(i + 1..self.len, i);
                self.len -= 1;
            } else {
                i += 1;
            }
        }
        if self.len >= MAX_DIRTY_LINE_RANGES {
            return false;
        }
        self.ranges.copy_within(i..self.len, i + 1);
        self.ranges[i] = (start, end);
        self.len += 1;
        true
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.ranges[..self.len].iter().copied()
    }
}

/// 自上一帧绘制以来通过 `FromHelper::Frame` 累积的纯 PTY 行更新。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingPtyDamage {
    /// 未收到任何 PTY 帧。
    #[default]
    None,
    /// 仅单个活动可见窗格收到纯净局部 `FromHelper::Frame`。
    SinglePane {
        pane_id: u16,
        dirty_lines: LineRanges,
    },
    /// 存在不可走局部增量的变更（整屏帧、多窗格同时更新、非 Frame 事件等）。
    Invalidate,
}

/// 单个可见窗格在上一成功呈现帧中的视口与装饰几何快照。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PaneViewportSnapshot {
    pub(crate) pane_id: u16,
    pub(crate) card: Rect,
    pub(crate) view: Rect,
    /// 物理像素对齐的安全像素搬移矩形（不含右侧滚动条/历史轨、吸顶条阴影、四边圆角与外框）。
    pub(crate) scroll_area: Rect,
    /// 若为 `true`，说明 `view` 右缘全部落在 `scroll_area` 内（仅需局部修补滑块，无需重绘右侧文本列）。
    pub(crate) scroll_covers_view_right: bool,
    /// 右侧排除条（用于 `scroll_covers_view_right == false` 时整条重绘）。
    pub(crate) right_strip: Rect,
    /// 本帧顶部可见显示行序号（`TermTab::viewport` 输出的 `first`）。
    pub(crate) first: u64,
    /// 顶部可见行的绝对行号锚点（用于满回滚缓冲/折叠时准确作差）。
    pub(crate) anchor_line: Option<u64>,
    /// 本帧顶部可见行的物理像素纵坐标。
    pub(crate) origin_px: i32,
    /// 本帧行高（物理像素整数）。
    pub(crate) lh_px: i32,
    /// 本帧内容末尾行号（用于检测运行中命令块左侧色带底部 2px 端点变化）。
    pub(crate) content_end: u64,
    /// 本帧吸顶命令块 ID。
    pub(crate) sticky_block_id: Option<u32>,
    /// 吸顶条下方与 `scroll_area.y` 之间的阴影条带（滚动时需补绘，避免阴影下方的几像素文字冻住）。
    pub(crate) sticky_shadow_strip: Option<Rect>,
    /// 本帧光标所在逻辑矩形（若在视口内可见）。
    pub(crate) cursor_rect: Option<Rect>,
    /// 本帧光标是否实际绘出（综合 `cursor.visible` / `settle` / `blink.visible`）。
    pub(crate) cursor_drawn: bool,
    /// 本帧 IME 候选框锚点。
    pub(crate) ime_cursor: Option<Rect>,
    /// 本帧右上角浮动工具栏外包矩形（含阴影/描边外扩）。
    pub(crate) toolbar_rect: Option<Rect>,
    /// 本帧叠在当前窗格上方的稳态 Toast / 上传进度卡外包矩形（含外阴影，与窗格求交）。
    pub(crate) toast_rect: Option<Rect>,
    /// 本帧回滚条滑块外包矩形（含最大可能加宽与抗锯齿余量），无历史时为 `None`。
    pub(crate) scrollbar_thumb: Option<Rect>,
    /// 本帧回滚条最大回滚行数（判断历史增长导致的滑块比例变化）。
    pub(crate) scrollbar_max: usize,
    /// 本帧回滚条是否可见（`opacity > 0.005`）或正有动画。
    pub(crate) scrollbar_active: bool,
    /// 本帧回滚条是否正处于淡入/淡出或加宽过渡动画中（动画期间每帧均需重绘滑块）。
    pub(crate) scrollbar_animating: bool,
    /// 本帧该窗格其余关键绘制状态摘要（折叠、选区、反色、状态进度、锁定、焦点等）。
    pub(crate) state_hash: u64,
}

/// 跨帧维护的终端滚动像素搬移状态（装箱在 `RenderCache` 内，零 `TincApp` 体积增长）。
#[derive(Debug, Default)]
pub(crate) struct ScrollBlitState {
    pub(crate) scale: f32,
    pub(crate) active_tab: usize,
    pub(crate) window_size: (f32, f32),
    /// 上一帧是否已记录可直接用于像素搬移的干净基线。
    pub(crate) valid: bool,
    /// 本帧绘制前是否收到了非滚动/非纯单窗格 PTY 的界面重绘请求。
    pub(crate) content_invalidated: bool,
    /// 本帧绘制前是否存在待处理的纯净终端视口滚动。
    pub(crate) pending_scroll: bool,
    /// 上一次捕获视口基线时的光标闪烁可见态（闪烁翻转时必须更新基线）。
    pub(crate) last_blink_visible: bool,
    /// 上一帧活动标签各可见窗格的视口快照。
    pub(crate) panes: Vec<PaneViewportSnapshot>,
    /// 本帧绘制前累积的纯 PTY 行更新。
    pub(crate) pending_pty: PendingPtyDamage,
}

impl ScrollBlitState {
    /// 标记本帧存在非滚屏/非纯单窗格 PTY 的界面变化（必须走常规重绘并重建基线）。
    #[inline]
    pub(crate) fn invalidate_content(&mut self) {
        self.content_invalidated = true;
        self.pending_pty = PendingPtyDamage::Invalidate;
    }

    /// 清除历史基线（窗口隐藏、渲染器失效或呈现被跳过时调用）。
    #[inline]
    pub(crate) fn reset_baseline(&mut self) {
        self.valid = false;
        self.panes.clear();
        self.content_invalidated = false;
        self.pending_scroll = false;
        self.pending_pty = PendingPtyDamage::None;
    }

    /// 记录一次纯单窗格局部 `FromHelper::Frame` 的绝对行号区间集合（零堆分配）；超限时自动升级为 `Invalidate`。
    pub(crate) fn record_pty_ranges(&mut self, pane_id: u16, incoming: LineRanges) {
        match &mut self.pending_pty {
            PendingPtyDamage::Invalidate => {}
            PendingPtyDamage::None => {
                self.pending_pty = PendingPtyDamage::SinglePane {
                    pane_id,
                    dirty_lines: incoming,
                };
            }
            PendingPtyDamage::SinglePane {
                pane_id: existing,
                dirty_lines,
            } => {
                if *existing != pane_id {
                    self.pending_pty = PendingPtyDamage::Invalidate;
                    return;
                }
                for (s, e) in incoming.iter() {
                    if !dirty_lines.add(s, e) {
                        self.pending_pty = PendingPtyDamage::Invalidate;
                        return;
                    }
                }
            }
        }
    }
}

/// 帧前视口搬移与增量脏区规划结果。
// 固定容量内联数组避免局部帧热路径临时堆分配，故保留枚举内嵌 DamageRects。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ScrollBlitPlan {
    /// 可走局部重绘路径：可选的单窗格 `scroll_next_frame` + 少量额外 `damage_next_frame` 矩形。
    Partial {
        scroll: Option<(Rect, f32)>,
        damage: DamageRects,
        active_cursor: Option<Rect>,
        active_ime_cursor: Option<Rect>,
    },
    /// 条件不满足，安全回退常规绘制路径。
    Fallback,
}

impl App {
    /// 判断指定窗格当前是否会绘制右侧会话历史细竖条（与 `view/terminal/session_history.rs` 同源条件）。
    pub(crate) fn pane_has_session_history_rail(&self, tab: &TermTab, card: Rect, view: Rect) -> bool {
        self.prefs_state.prefs.session_history
            && card.w >= 160.0
            && view.h >= 80.0
            && tab.ended.is_none()
            && !tab.modes.has(Modes::ALT_SCREEN)
            && !self
                .tabs_state
                .agent_panel
                .session_history
                .turns_for(tab.id)
                .is_empty()
    }

    /// 检查右上角 Toast / 上传进度卡片当前是否处于稳态（无进出场动效且已缓存外包矩形）：
    /// - 进出场动画期间或尚未测出外包矩形返回 `None`（保守回退整帧）；
    /// - 无 Toast 显示返回 `Some(None)`；
    /// - 稳态显示返回 `Some(Some(toast_damage_rect))`，供 `scroll_blit` 做局部残影修补。
    fn steady_toast_damage_rect(&self) -> Option<Option<Rect>> {
        if self.tabs_state.header_state.toast.leaving.is_some() {
            return None;
        }
        let animations = self.animations_enabled();
        let settle = std::time::Duration::from_millis(20);
        let has_error_toast = self.tabs_state.header_state.toast.error.is_some();
        if has_error_toast
            && animations
            && self
                .tabs_state
                .header_state
                .toast
                .entered
                .is_some_and(|at| at.elapsed() < super::agent_panel::POPUP_IN + settle)
        {
            return None;
        }
        let upload = self
            .transport_state
            .paste_state
            .upload_progress
            .as_deref()
            .and_then(super::paste::UploadProgress::visible_elapsed);
        if animations && upload.is_some_and(|vis| vis < super::agent_panel::POPUP_IN + settle) {
            return None;
        }
        if !has_error_toast && upload.is_none() {
            return Some(None);
        }
        self.runtime_caches
            .render_cache
            .toast_damage_rect
            .map(Some)
    }

    /// 采集当前活动标签中所有可见窗格的视口快照（供帧前对比与帧后落盘共用）。
    pub(crate) fn collect_pane_snapshots(&self, scale: f32) -> Option<Vec<PaneViewportSnapshot>> {
        if self.settings.open
            || self.window_host.flags.is_settings_window
            || self.window_host.flags.crashed
            || self.has_blocking_overlay_for_partial_damage()
            || self.tabs_state.search_state.find.is_some()
            || self.tabs_state.header_state.toolbar_leaving.is_some()
            || self.tabs_state.agent_panel.inline_agent.active.is_some()
            || !self.tabs_state.pane_ui.external_writes.is_empty()
            || !self.tabs_state.pane_ui.bell_flashes.is_empty()
            || !self.ime.preedit.is_empty()
            || self.tabs_state.header_state.hover_state.hover_link.is_some()
            || self.tabs_state.header_state.hover_state.link_hints.is_some()
        {
            return None;
        }
        let steady_toast = self.steady_toast_damage_rect()?;
        // 工具栏正在播放滑入动画期间保守回退，等 150ms 稳态后自动启用搬移。
        if let Some((_, entered_at)) = self.tabs_state.header_state.toolbar_entered
            && self.animations_enabled()
            && entered_at.elapsed() < super::agent_panel::POPUP_IN + std::time::Duration::from_millis(20)
        {
            return None;
        }
        let lh = self.theme_state.fonts.terminal_line_height;
        if !is_whole_pixel(lh, scale) {
            return None;
        }
        let lh_px = (lh * scale).round() as i32;
        if lh_px <= 0 {
            return None;
        }
        let tab = self.tabs_state.tabs.get(self.tabs_state.active)?;
        let (rects, _) = self.active_pane_layout();
        let focused_at = tab.pane_at();
        let pane_order = tab.split_order();
        let pane_count = pane_order.len();
        let broadcasting = self.active_tab_broadcast().is_some();
        let hover_pane = self.tabs_state.header_state.hover_state.hover_pane;
        let cell = self.theme_state.metrics.terminal_cell;
        let mut out = Vec::with_capacity(pane_count);

        for (i, pane) in pane_order.into_iter().enumerate() {
            let Some(card) = rects.get(i).copied().flatten() else {
                continue;
            };
            if pane.ended.is_some() || !pane.images.is_empty() {
                return None;
            }
            let view = self.grid_rect_for(card);
            if view.w <= 0.0 || view.h <= 0.0 {
                return None;
            }
            let is_active_pane = i == focused_at;
            let pane_focused =
                self.window_host.flags.focused && is_active_pane && self.focus == Focus::Terminal;
            let (first, cut) = pane.viewport();
            let raw_origin = view.y - cut * lh;
            let origin = snap_to_pixel(raw_origin, scale);
            let origin_px = (origin * scale).round() as i32;
            let anchor_line = pane.row_at(first).map(|r| r.line(pane));

            let sticky_idx = pane.sticky();
            let sticky_block_id = sticky_idx.and_then(|idx| pane.blocks.get(idx)).map(|b| b.id);
            let sticky_band_bottom = sticky_idx.map(|_| self.sticky_band_for(card).bottom());
            let top_min = if let Some(sb_bottom) = sticky_band_bottom {
                sb_bottom + STICKY_SHADOW_CLEARANCE
            } else if broadcasting {
                view.y.max(card.y + 5.0)
            } else {
                view.y
            };
            let has_progress = pane
                .status
                .as_ref()
                .is_some_and(|s| s.progress.is_some());
            let bottom_max = if has_progress {
                view.bottom().min(card.bottom() - 5.0)
            } else {
                view.bottom()
            };

            let has_rail = self.pane_has_session_history_rail(pane, card, view);
            let sb_target = super::geometry::ScrollbarTarget::Terminal(pane.id);
            let (sb_opacity, sb_heat, sb_animating) = self
                .runtime_caches
                .render_cache
                .scrollbars
                .peek_state(sb_target, self.animations_enabled());
            let pad = f32::from(self.prefs_state.prefs.terminal_padding);
            let right_reserve = if has_rail {
                SESSION_RAIL_RIGHT_RESERVE
            } else if sb_heat > 0.001 || pad < 8.0 {
                SCROLLBAR_ACTIVE_RIGHT_RESERVE
            } else {
                SCROLLBAR_IDLE_RIGHT_RESERVE
            };
            let left_x = card.x + 3.5;
            let right_x = (card.right() - right_reserve).max(left_x);
            let raw_scroll_area = Rect::new(
                left_x,
                top_min,
                (right_x - left_x).max(0.0),
                (bottom_max - top_min).max(0.0),
            );
            let scroll_area = align_rect_inward(raw_scroll_area, scale);
            let corners = self.island_corners(card);
            // 确保四边不会在 `view` 顶部/底部/左侧留下未参与搬移的 1px 冻结残条，且严格避开圆角弧线。
            let top_clean = sticky_band_bottom.is_some()
                || ((scroll_area.y - view.y).abs() < 1e-3 && top_min <= view.y + 1e-3);
            let bottom_clean =
                (view.bottom() - scroll_area.bottom()).abs() < 1e-3 && bottom_max >= view.bottom() - 1e-3;
            let left_clean = scroll_area.x <= card.x + super::terminal::BAND_X - 0.5;
            if !top_clean
                || !bottom_clean
                || !left_clean
                || !rect_inside_rounded_corners(scroll_area, card, corners, CORNER_SAFE_MARGIN)
            {
                return None;
            }
            let scroll_covers_view_right =
                !has_rail && scroll_area.right() >= view.right() - 1e-3;
            let right_strip = Rect::new(
                scroll_area.right(),
                view.y,
                (card.right() - scroll_area.right()).max(0.0),
                view.h,
            );
            let sticky_shadow_strip = sticky_band_bottom.and_then(|sb_bottom| {
                let h = (scroll_area.y - sb_bottom).max(0.0);
                (h > 0.0).then_some(Rect::new(scroll_area.x, sb_bottom, scroll_area.w, h))
            });

            // 光标位置与可见性计算（与 `view/terminal.rs::draw_pane` 同源）。
            let cursor_abs = pane.history.1 + u64::from(pane.cursor.row);
            let cursor_display = pane.display_of(cursor_abs);
            let cursor_y = if cursor_display >= first {
                let y = origin + (cursor_display - first) as f32 * lh;
                (y < view.bottom() && y + lh > view.y).then_some(y)
            } else {
                None
            };
            let cursor_rect = cursor_y.and_then(|y| {
                let line = pane.rows.get(usize::from(pane.cursor.row))?;
                let x = view.x + f32::from(pane.cursor.col) * cell;
                let w = cell * crate::view::terminal::grid_width_at(line, usize::from(pane.cursor.col)) as f32;
                Some(Rect::new(x, y, w, lh))
            });
            let (cursor_drawn, ime_cursor) = if let Some(at) = cursor_rect {
                let (_, blink) = self.terminal_cursor(pane.cursor);
                let visible_now = pane.cursor.visible
                    && pane.settle.is_none()
                    && (!pane_focused || !blink || self.blink.visible);
                let ime = pane_focused.then(|| Rect::new(at.x.max(view.x), at.y, cell, lh));
                (visible_now, ime)
            } else {
                (false, None)
            };

            // 浮动工具栏几何（与 `view/terminal.rs::draw_pane_toolbar` 同源）。
            let fits_toolbar = card.w >= 148.0 && card.h >= 60.0;
            let show_toolbar = hover_pane == Some(pane.id) && fits_toolbar;
            let locked = self.is_pane_locked(pane.id);
            let toolbar_rect = if show_toolbar || (locked && card.w >= 40.0 && card.h >= 40.0) {
                let item_count = if show_toolbar {
                    if pane_count > 1 { 5 } else { 3 }
                } else {
                    1
                };
                let base_bar = pane_toolbar_base_rect(card, item_count, card.y + 8.0);
                let avoid = pane_focused.then_some(cursor_rect).flatten();
                let overlapped = avoid.is_some_and(|c| {
                    base_bar.x < c.right()
                        && base_bar.right() > c.x
                        && base_bar.y < c.bottom()
                        && base_bar.bottom() > c.y
                });
                if overlapped {
                    None
                } else {
                    Some(
                        base_bar
                            .inset(-TOOLBAR_SHADOW_PAD, -TOOLBAR_SHADOW_PAD)
                            .intersect(card),
                    )
                }
            } else {
                None
            };

            let toast_rect = steady_toast.and_then(|tr| {
                let clipped = tr.intersect(card);
                (clipped.w > 0.0 && clipped.h > 0.0).then_some(clipped)
            });

            let scrollbar_max = pane.max_scroll();
            let scrollbar_thumb = self
                .scrollbar_thumb_for(pane, card)
                .map(|(track, thumb)| scrollbar_thumb_damage_rect(track, thumb).intersect(card));
            let scrollbar_active = sb_opacity > 0.005 || sb_animating;
            let scrollbar_animating = sb_animating;

            // 对可能改变该窗格视觉但不在上面字段体现的状态做摘要。
            let mut hasher = DefaultHasher::new();
            pane.modes.has(Modes::REVERSE).hash(&mut hasher);
            pane.modes.has(Modes::ALT_SCREEN).hash(&mut hasher);
            pane.folded.len().hash(&mut hasher);
            for &bid in &pane.folded {
                bid.hash(&mut hasher);
            }
            pane.jump.hash(&mut hasher);
            pane.selection.is_some().hash(&mut hasher);
            if let Some(sel) = pane.selection {
                sel.anchor.line.hash(&mut hasher);
                sel.anchor.col.hash(&mut hasher);
                sel.head.line.hash(&mut hasher);
                sel.head.col.hash(&mut hasher);
            }
            self.pointer.rect_select.hash(&mut hasher);
            is_active_pane.hash(&mut hasher);
            pane_focused.hash(&mut hasher);
            locked.hash(&mut hasher);
            broadcasting.hash(&mut hasher);
            has_rail.hash(&mut hasher);
            if is_active_pane {
                self.tabs_state.header_state.hover_state.hover_band.hash(&mut hasher);
                self.tabs_state.header_state.hover_state.hover_sticky.hash(&mut hasher);
            }
            let state_hash = hasher.finish();

            out.push(PaneViewportSnapshot {
                pane_id: pane.id,
                card,
                view,
                scroll_area,
                scroll_covers_view_right,
                right_strip,
                first,
                anchor_line,
                origin_px,
                lh_px,
                content_end: pane.content_end(),
                sticky_block_id,
                sticky_shadow_strip,
                cursor_rect,
                cursor_drawn,
                ime_cursor,
                toolbar_rect,
                toast_rect,
                scrollbar_thumb,
                scrollbar_max,
                scrollbar_active,
                scrollbar_animating,
                state_hash,
            });
        }

        (!out.is_empty()).then_some(out)
    }

    /// 帧前规划是否可走「单窗格像素搬移 / 行级局部重绘」快路径。
    pub(crate) fn plan_scroll_or_pty_blit(
        &self,
        scale: f32,
        window_rect: Rect,
        cur_panes: &[PaneViewportSnapshot],
    ) -> ScrollBlitPlan {
        let state = &self.runtime_caches.render_cache.scroll_blit;
        if !state.valid
            || state.content_invalidated
            || matches!(state.pending_pty, PendingPtyDamage::Invalidate)
            || (state.scale - scale).abs() > 1e-4
            || state.active_tab != self.tabs_state.active
            || state.window_size != (window_rect.w, window_rect.h)
            || state.panes.len() != cur_panes.len()
        {
            return ScrollBlitPlan::Fallback;
        }
        let Some(active_group) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return ScrollBlitPlan::Fallback;
        };

        let pty_single = match state.pending_pty {
            PendingPtyDamage::None => None,
            PendingPtyDamage::SinglePane {
                pane_id,
                dirty_lines,
            } => Some((pane_id, dirty_lines)),
            PendingPtyDamage::Invalidate => return ScrollBlitPlan::Fallback,
        };

        // 找出唯一发生视口移动或局部 PTY 行变更的窗格；若多于 1 个窗格变化则回退常规绘制。
        let mut changed_idx: Option<(usize, i32)> = None;
        for (idx, (prev, cur)) in state.panes.iter().zip(cur_panes.iter()).enumerate() {
            if prev.pane_id != cur.pane_id
                || prev.card != cur.card
                || prev.scroll_area != cur.scroll_area
                || prev.lh_px != cur.lh_px
                || prev.state_hash != cur.state_hash
                || prev.sticky_block_id != cur.sticky_block_id
            {
                return ScrollBlitPlan::Fallback;
            }
            // 工具栏或稳态 Toast 显隐/几何变化需走常规帧同步重建 `header_hits` 与滑入动画。
            if prev.toolbar_rect != cur.toolbar_rect || prev.toast_rect != cur.toast_rect {
                return ScrollBlitPlan::Fallback;
            }
            let Some(pane) = active_group.panes().find(|p| p.id == cur.pane_id) else {
                return ScrollBlitPlan::Fallback;
            };
            let dy_px = match (prev.anchor_line, cur.anchor_line) {
                (Some(anchor), Some(_)) if anchor >= pane.history.0 => {
                    let new_d = pane.display_of(anchor);
                    let delta_rows = new_d as i64 - cur.first as i64;
                    let shifted = i64::from(cur.origin_px) + delta_rows * i64::from(cur.lh_px)
                        - i64::from(prev.origin_px);
                    let Ok(dy) = i32::try_from(shifted) else {
                        return ScrollBlitPlan::Fallback;
                    };
                    dy
                }
                (None, None) if prev.first == cur.first && prev.origin_px == cur.origin_px => 0,
                _ => return ScrollBlitPlan::Fallback,
            };
            let is_pty_pane = pty_single.is_some_and(|(pid, _)| pid == cur.pane_id);
            let cursor_changed =
                prev.cursor_drawn != cur.cursor_drawn || prev.cursor_rect != cur.cursor_rect;
            let sb_changed = prev.scrollbar_thumb != cur.scrollbar_thumb
                || prev.scrollbar_max != cur.scrollbar_max
                || prev.scrollbar_active != cur.scrollbar_active
                || prev.scrollbar_animating
                || cur.scrollbar_animating;
            let content_end_changed = prev.content_end != cur.content_end;
            let pane_changed = dy_px != 0
                || is_pty_pane
                || cursor_changed
                || sb_changed
                || content_end_changed;
            if pane_changed {
                if changed_idx.is_some() {
                    return ScrollBlitPlan::Fallback;
                }
                changed_idx = Some((idx, dy_px));
            }
        }

        let focused_pane_id = active_group.id;
        let active_snap = cur_panes.iter().find(|p| p.pane_id == focused_pane_id);
        let active_cursor = active_snap.and_then(|p| p.cursor_drawn.then_some(p.cursor_rect).flatten());
        let active_ime_cursor = active_snap.and_then(|p| p.ime_cursor);

        let Some((idx, dy_px)) = changed_idx else {
            return ScrollBlitPlan::Fallback;
        };

        let prev = &state.panes[idx];
        let cur = &cur_panes[idx];
        let Some(pane) = active_group.panes().find(|p| p.id == cur.pane_id) else {
            return ScrollBlitPlan::Fallback;
        };
        let scroll_h_px = (cur.scroll_area.h * scale).round() as i32;
        if scroll_h_px <= 0 {
            return ScrollBlitPlan::Fallback;
        }
        // 大跨度跳转（例如 PageUp/Home 整屏以上）没有可复用像素，直接回退常规帧。
        if dy_px.unsigned_abs() >= scroll_h_px as u32 {
            return ScrollBlitPlan::Fallback;
        }

        let dy_logical = dy_px as f32 / scale;
        let mut extra = FrameDamage::None;

        // 1. 吸顶阴影条带与滚动条 / 右侧排除条修补。
        let scroll_moved = dy_px != 0;
        if scroll_moved
            && let Some(shadow_strip) = cur.sticky_shadow_strip
        {
            extra.add_rect(shadow_strip);
        }
        let sb_changed = scroll_moved
            || prev.scrollbar_thumb != cur.scrollbar_thumb
            || prev.scrollbar_max != cur.scrollbar_max
            || prev.scrollbar_active != cur.scrollbar_active
            || prev.scrollbar_animating
            || cur.scrollbar_animating;
        if scroll_moved && !cur.scroll_covers_view_right {
            // 右侧有文本列或会话历史轨未被 `scroll_area` 覆盖，需重绘整条右侧窄条。
            extra.add_rect(cur.right_strip);
        } else if sb_changed {
            // 仅在滚动条可见、曾可见或发生了用户回滚（`scroll > 0` / `scroll_frac > 0` 会唤醒滚动条淡入）时修补滑块。
            let will_reveal_sb = pane.scroll > 0 || pane.scroll_frac > 0.0;
            if prev.scrollbar_active || cur.scrollbar_active || will_reveal_sb {
                if let (Some(a), Some(b)) = (prev.scrollbar_thumb, cur.scrollbar_thumb) {
                    extra.add_rect(union_rect(a, b));
                } else if let Some(r) = prev.scrollbar_thumb.or(cur.scrollbar_thumb) {
                    extra.add_rect(r);
                }
            }
        }

        // 2. 右上角浮动工具栏与稳态 Toast 修补（防止 `move_rect` 拖出浮层残影；显隐/尺寸变化已在上面回退常规帧）。
        if scroll_moved {
            let mut overlay_damage = Rect::default();
            for rect in [cur.toolbar_rect, cur.toast_rect].into_iter().flatten() {
                let ghost =
                    Rect::new(rect.x, rect.y + dy_logical, rect.w, rect.h).intersect(cur.scroll_area);
                overlay_damage = union_rect(overlay_damage, union_rect(rect, ghost));
            }
            if overlay_damage.w > 0.0 && overlay_damage.h > 0.0 {
                extra.add_rect(overlay_damage);
            }
        }

        // 3. 局部 PTY 行更新与运行中命令块色带端点修补。
        let lh = self.theme_state.fonts.terminal_line_height;
        let origin = cur.origin_px as f32 / scale;
        let add_abs_line_range = |start: u64, end: u64, damage: &mut FrameDamage| {
            if end <= start {
                return;
            }
            let d0 = pane.display_of(start);
            let d1 = pane.display_of(end.saturating_sub(1)) + 1;
            if d1 <= cur.first {
                return;
            }
            let y0 = origin + (d0 as i64 - cur.first as i64) as f32 * lh;
            let y1 = origin + (d1 as i64 - cur.first as i64) as f32 * lh;
            let raw = Rect::new(cur.card.x + 1.0, y0, (cur.card.w - 2.0).max(0.0), (y1 - y0).max(0.0));
            let clipped = raw.intersect(Rect::new(cur.card.x + 1.0, cur.view.y, (cur.card.w - 2.0).max(0.0), cur.view.h));
            if clipped.w > 0.0 && clipped.h > 0.0 {
                damage.add_rect(clipped);
            }
        };
        if let Some((_, dirty_lines)) = pty_single {
            for (s, e) in dirty_lines.iter() {
                add_abs_line_range(s, e, &mut extra);
            }
        }
        if prev.content_end != cur.content_end && prev.content_end > 0 {
            let edge = prev.content_end - 1;
            add_abs_line_range(edge, edge + 1, &mut extra);
        }

        // 4. 光标位置或显隐变更修补（纯滚动时若光标随内容整体平移且显隐不变，则无需额外修补）。
        let cursor_translated_identically = prev.cursor_drawn == cur.cursor_drawn
            && match (prev.cursor_rect, cur.cursor_rect) {
                (Some(old), Some(new)) => {
                    (old.x - new.x).abs() < 0.01
                        && (old.w - new.w).abs() < 0.01
                        && (old.y + dy_logical - new.y).abs() < (0.5 / scale.max(1.0))
                        && old.y >= cur.scroll_area.y
                        && old.bottom() <= cur.scroll_area.bottom()
                        && new.y >= cur.scroll_area.y
                        && new.bottom() <= cur.scroll_area.bottom()
                }
                (None, None) => true,
                _ => false,
            };
        if !cursor_translated_identically {
            if prev.cursor_drawn
                && let Some(old) = prev.cursor_rect
            {
                let old_moved = if scroll_moved {
                    Rect::new(old.x, old.y + dy_logical, old.w, old.h).intersect(cur.scroll_area)
                } else {
                    old
                };
                if old_moved.w > 0.0 && old_moved.h > 0.0 {
                    extra.add_rect(old_moved.inset(-1.0, -1.0));
                }
                // 若旧光标在 `scroll_area` 外（例如贴近吸顶条下方）也补齐原位。
                if scroll_moved && (old.y < cur.scroll_area.y || old.bottom() > cur.scroll_area.bottom()) {
                    extra.add_rect(old.inset(-1.0, -1.0));
                }
            }
            if cur.cursor_drawn
                && let Some(new) = cur.cursor_rect
            {
                extra.add_rect(new.inset(-1.0, -1.0));
            }
        }

        // 5. 核算总受损矩形数（含 `scroll_next_frame` 的 `left_behind`）与面积阈值。
        let left_behind = if scroll_moved {
            let h = dy_logical.abs();
            let y = if dy_px > 0 {
                cur.scroll_area.y
            } else {
                cur.scroll_area.bottom() - h
            };
            Some(Rect::new(cur.scroll_area.x, y, cur.scroll_area.w, h))
        } else {
            None
        };

        let mut total_check = extra.clone();
        if let Some(lb) = left_behind {
            total_check.add_rect(lb);
        }
        let window_area = window_rect.w.max(0.0) * window_rect.h.max(0.0);
        if window_area <= 0.0 {
            return ScrollBlitPlan::Fallback;
        }
        let FrameDamage::Partial(checked_rects) = total_check else {
            // `None` 表示零受损（例如后台滚动了视口外行），`Full` 表示超过 3 槽位。
            return ScrollBlitPlan::Fallback;
        };
        let total_area: f32 = checked_rects
            .iter()
            .map(|r| {
                let c = r.intersect(window_rect);
                c.w * c.h
            })
            .sum();
        if total_area / window_area > MAX_BLIT_DAMAGE_RATIO {
            return ScrollBlitPlan::Fallback;
        }

        // `damage` 仅包含需要额外调用 `damage_next_frame` 的矩形（不含 `left_behind`）。
        let damage = match extra {
            FrameDamage::None => DamageRects::default(),
            FrameDamage::Partial(rects) => {
                let mut clipped = DamageRects::default();
                for &r in rects.iter() {
                    let c = r.intersect(window_rect);
                    if c.w > 0.0 && c.h > 0.0 {
                        clipped.push_if_room(c);
                    }
                }
                clipped
            }
            FrameDamage::Full => return ScrollBlitPlan::Fallback,
        };

        ScrollBlitPlan::Partial {
            scroll: scroll_moved.then_some((cur.scroll_area, dy_logical)),
            damage,
            active_cursor,
            active_ime_cursor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_and_whole_pixel_behave_accurately() {
        assert_eq!(snap_to_pixel(10.26, 2.0), 10.5);
        assert_eq!(snap_to_pixel(10.24, 2.0), 10.0);
        assert!(is_whole_pixel(10.5, 2.0));
        assert!(!is_whole_pixel(10.3, 2.0));
        assert!(is_whole_pixel(18.0, 1.0));
        assert!(!is_whole_pixel(18.0, 1.1));
    }

    #[test]
    fn align_rect_inward_guarantees_exact_physical_edges() {
        let aligned = align_rect_inward(Rect::new(3.2, 8.1, 100.3, 50.4), 2.0);
        assert!(is_whole_pixel(aligned.x, 2.0));
        assert!(is_whole_pixel(aligned.y, 2.0));
        assert!(is_whole_pixel(aligned.right(), 2.0));
        assert!(is_whole_pixel(aligned.bottom(), 2.0));
        assert!(aligned.x >= 3.2 && aligned.y >= 8.1);
        assert!(aligned.right() <= 103.5 && aligned.bottom() <= 58.5);
    }

    #[test]
    fn rounded_corner_clearance_checks_default_and_zero_padding() {
        let card = Rect::new(0.0, 0.0, 800.0, 600.0);
        let corners = [10.0; 4];
        // 默认 8px 上下内边距、3.5px 左侧、7.5px 右侧应严格落在圆角内侧。
        let ok = Rect::new(3.5, 8.0, 800.0 - 11.0, 600.0 - 16.0);
        assert!(rect_inside_rounded_corners(ok, card, corners, CORNER_SAFE_MARGIN));
        // 0px 上下内边距侵入圆角弧线，应被拒绝。
        let bad = Rect::new(3.5, 1.0, 800.0 - 11.0, 598.0);
        assert!(!rect_inside_rounded_corners(bad, card, corners, CORNER_SAFE_MARGIN));
    }

    #[test]
    fn line_ranges_merge_adjacent_and_reject_overflow() {
        let mut lr = LineRanges::default();
        assert!(lr.add(10, 11));
        assert!(lr.add(11, 12));
        assert!(lr.add(9, 10));
        assert_eq!(lr.iter().collect::<Vec<_>>(), vec![(9, 12)]);

        assert!(lr.add(20, 21));
        assert!(lr.add(30, 31));
        assert!(lr.add(40, 41));
        assert!(!lr.add(50, 51));
    }

    #[test]
    fn record_pty_ranges_merges_single_pane_and_invalidates_on_multi_pane() {
        let mut st = ScrollBlitState::default();
        let mut r1 = LineRanges::default();
        assert!(r1.add(100, 103));
        st.record_pty_ranges(1, r1);
        assert_eq!(
            st.pending_pty,
            PendingPtyDamage::SinglePane {
                pane_id: 1,
                dirty_lines: r1,
            }
        );
        // 同一窗格连续到达的新行继续合并。
        let mut r2 = LineRanges::default();
        assert!(r2.add(103, 105));
        st.record_pty_ranges(1, r2);
        assert_eq!(
            st.pending_pty,
            PendingPtyDamage::SinglePane {
                pane_id: 1,
                dirty_lines: {
                    let mut lr = LineRanges::default();
                    lr.add(100, 105);
                    lr
                }
            }
        );
        // 不同窗格同时更新必须退回 Invalidate。
        let mut r3 = LineRanges::default();
        assert!(r3.add(50, 51));
        st.record_pty_ranges(2, r3);
        assert_eq!(st.pending_pty, PendingPtyDamage::Invalidate);
    }

    #[test]
    fn offscreen_scroll_next_frame_matches_full_redraw_pixel_for_pixel() {
        use cpui_render::{Color, Font, Renderer};

        let (w, h, scale) = (200.0_f32, 160.0_f32, 2.0_f32);
        let bg = Color::hex(0x1e1e2e);
        let fg = Color::hex(0xcdd6f4);
        let bar_bg = Color::hex(0x313244);
        let accent = Color::hex(0x89b4fa);
        let card = Rect::new(4.0, 4.0, 192.0, 152.0);
        let scroll_area = align_rect_inward(Rect::new(8.0, 12.0, 176.0, 136.0), scale);
        let toolbar = Rect::new(140.0, 14.0, 40.0, 18.0);
        let lh = 16.0_f32;

        let draw_scene = |frame: &mut cpui_render::Frame<'_>, scroll_px: f32, thumb_y: f32| {
            frame.rect(card, bg);
            let origin = snap_to_pixel(12.0 - scroll_px, scale);
            let font = Font::mono(12.0);
            let m = frame.metrics(font);
            for row in 0..14 {
                let y = origin + row as f32 * lh;
                let r = Rect::new(12.0, y, 168.0, lh);
                if y + lh <= 12.0 || y >= 148.0 {
                    continue;
                }
                let baseline = snap_to_pixel(
                    r.y + (r.h - (m.ascent + m.descent)) / 2.0 + m.ascent,
                    scale,
                );
                let text = match row % 3 {
                    0 => "cargo test --offline",
                    1 => "running 42 tests ok",
                    _ => "scroll_next_frame 123",
                };
                frame.cell_ascii_run(font, (r.x, baseline), m.cell, text, fg, scroll_area);
            }
            // 固定右上角工具栏与右侧滚动条滑块。
            frame.rect_clipped(toolbar, 4.0, bar_bg, card);
            frame.rect_clipped(Rect::new(186.0, thumb_y, 6.0, 28.0), 3.0, accent, card);
        };

        let Ok(mut fast) = Renderer::offscreen(w, h, scale, bg) else {
            return;
        };
        let Ok(mut reference) = Renderer::offscreen(w, h, scale, bg) else {
            return;
        };
        // 第 1 帧：初始位置。
        fast.draw(|frame| draw_scene(frame, 0.0, 20.0));
        // 第 2 帧：滚动奇数物理像素（7px = 3.5 逻辑像素），测试 Retina 2x 物理像素对齐 + 工具栏残影修复 + 滑块移动。
        let dy = -3.5_f32;
        let tb_ghost = Rect::new(toolbar.x, toolbar.y + dy, toolbar.w, toolbar.h).intersect(scroll_area);
        fast.scroll_next_frame(scroll_area, 0.0, dy);
        fast.damage_next_frame(union_rect(toolbar, tb_ghost));
        fast.damage_next_frame(union_rect(
            Rect::new(184.0, 18.0, 10.0, 32.0),
            Rect::new(184.0, 26.0, 10.0, 32.0),
        ));
        fast.draw(|frame| draw_scene(frame, 3.5, 28.0));

        // 参照组：整帧重绘。
        reference.draw(|frame| draw_scene(frame, 3.5, 28.0));

        let a = fast.snapshot().expect("fast snapshot");
        let b = reference.snapshot().expect("reference snapshot");
        assert_eq!((a.width, a.height), (b.width, b.height));
        assert_eq!(a.pixels, b.pixels, "scroll_next_frame 渲染结果必须与整帧重绘逐像素一致");
    }

    #[test]
    fn offscreen_scroll_next_frame_with_shadowed_toast_matches_full_redraw() {
        use cpui_render::{Color, Font, Renderer};

        let (w, h, scale) = (260.0_f32, 180.0_f32, 2.0_f32);
        let bg = Color::hex(0x1e1e2e);
        let fg = Color::hex(0xcdd6f4);
        let popup_bg = Color::hex(0x313244);
        let shadow = Color::hex(0x000000).alpha(0.35);
        let card = Rect::new(4.0, 4.0, 252.0, 172.0);
        let scroll_area = align_rect_inward(Rect::new(8.0, 12.0, 236.0, 156.0), scale);
        let toast = Rect::new(110.0, 14.0, 134.0, 38.0);
        let toast_damage = toast.inset(-24.0, -24.0).intersect(Rect::new(0.0, 0.0, w, h));
        let lh = 16.0_f32;

        let draw_scene = |frame: &mut cpui_render::Frame<'_>, scroll_px: f32| {
            frame.rect(card, bg);
            let origin = snap_to_pixel(12.0 - scroll_px, scale);
            let font = Font::mono(12.0);
            let m = frame.metrics(font);
            for row in 0..16 {
                let y = origin + row as f32 * lh;
                if y + lh <= 12.0 || y >= 168.0 {
                    continue;
                }
                let baseline = snap_to_pixel(
                    y + (lh - (m.ascent + m.descent)) / 2.0 + m.ascent,
                    scale,
                );
                frame.cell_ascii_run(
                    font,
                    (12.0, baseline),
                    m.cell,
                    "toast overlay scroll test line",
                    fg,
                    scroll_area,
                );
            }
            // 不透明 Toast 卡片 + 柔影外扩。
            let covered = frame.covered(toast, 8.0);
            frame.shadow(toast, 8.0, 10.0, 4.0, shadow, Some(covered));
            frame.rounded(toast, 8.0, popup_bg);
        };

        let Ok(mut fast) = Renderer::offscreen(w, h, scale, bg) else {
            return;
        };
        let Ok(mut reference) = Renderer::offscreen(w, h, scale, bg) else {
            return;
        };
        fast.draw(|frame| draw_scene(frame, 0.0));
        let dy = -5.5_f32;
        let ghost = Rect::new(
            toast_damage.x,
            toast_damage.y + dy,
            toast_damage.w,
            toast_damage.h,
        )
        .intersect(scroll_area);
        fast.scroll_next_frame(scroll_area, 0.0, dy);
        fast.damage_next_frame(union_rect(toast_damage, ghost));
        fast.draw(|frame| draw_scene(frame, 5.5));

        reference.draw(|frame| draw_scene(frame, 5.5));
        let a = fast.snapshot().expect("fast snapshot");
        let b = reference.snapshot().expect("reference snapshot");
        assert_eq!(a.pixels, b.pixels, "稳态 Toast 叠在上方时 scroll_next_frame 必须与整帧重绘逐像素一致");
    }

    #[test]
    fn offscreen_scroll_next_frame_with_sticky_band_matches_full_redraw() {
        use cpui_render::{Color, Font, Renderer};

        let (w, h, scale) = (240.0_f32, 180.0_f32, 2.0_f32);
        let frame_bg = Color::hex(0x1e2127);
        let pane_bg = Color::hex(0x252930);
        let fg = Color::hex(0xced3db);
        let shadow = Color::hex(0x000000).alpha(0.5);
        let card = Rect::new(8.0, 8.0, 224.0, 164.0);
        let pad = 8.0_f32;
        let lh = 16.0_f32;
        let view = Rect::new(card.x + 10.0, card.y + pad, card.w - 20.0, card.h - 2.0 * pad);
        let band = Rect::new(card.x, card.y, card.w, pad + lh);
        let scroll_area = align_rect_inward(
            Rect::new(
                card.x + 3.5,
                band.bottom() + STICKY_SHADOW_CLEARANCE,
                card.w - 11.0,
                view.bottom() - (band.bottom() + STICKY_SHADOW_CLEARANCE),
            ),
            scale,
        );
        let sticky_shadow_strip = Rect::new(
            scroll_area.x,
            band.bottom(),
            scroll_area.w,
            scroll_area.y - band.bottom(),
        );
        let base = [(card, pane_bg)];

        let draw_scene = |frame: &mut cpui_render::Frame<'_>, scroll_px: f32| {
            frame.base(&base);
            let origin = snap_to_pixel(view.y - scroll_px, scale);
            let font = Font::mono(12.0);
            let m = frame.metrics(font);
            for row in 0..16 {
                let y = origin + row as f32 * lh;
                if y + lh <= view.y || y >= view.bottom() {
                    continue;
                }
                let baseline = snap_to_pixel(
                    y + (lh - (m.ascent + m.descent)) / 2.0 + m.ascent,
                    scale,
                );
                frame.cell_ascii_run(
                    font,
                    (view.x, baseline),
                    m.cell,
                    "output line scrolling under sticky",
                    fg,
                    view,
                );
            }
            let covered = frame.covered(band, 0.0);
            let content = Rect::new(card.x, band.y, card.w, card.bottom() - band.y);
            frame.within(content, |frame| {
                frame.shadow(band, 0.0, 6.0, 0.0, shadow, Some(covered));
            });
            frame.surface_clipped(band, 0.0, pane_bg, card);
            let sticky_row = Rect::new(view.x, band.bottom() - lh, view.w, lh);
            let baseline = snap_to_pixel(
                sticky_row.y + (lh - (m.ascent + m.descent)) / 2.0 + m.ascent,
                scale,
            );
            frame.cell_ascii_run(
                font,
                (sticky_row.x, baseline),
                m.cell,
                "$ cargo test --offline",
                fg,
                Rect::new(view.x, band.y, view.w, band.h),
            );
        };

        let Ok(mut fast) = Renderer::offscreen(w, h, scale, frame_bg) else {
            return;
        };
        let Ok(mut reference) = Renderer::offscreen(w, h, scale, frame_bg) else {
            return;
        };
        fast.base_next_frame(&base);
        fast.draw(|frame| draw_scene(frame, 0.0));
        let dy = -6.0_f32;
        fast.base_next_frame(&base);
        fast.scroll_next_frame(scroll_area, 0.0, dy);
        fast.damage_next_frame(sticky_shadow_strip);
        fast.draw(|frame| draw_scene(frame, 6.0));

        reference.base_next_frame(&base);
        reference.draw(|frame| draw_scene(frame, 6.0));
        let a = fast.snapshot().expect("fast snapshot");
        let b = reference.snapshot().expect("reference snapshot");
        assert_eq!(a.pixels, b.pixels, "吸顶命令行 + base_next_frame + scroll_next_frame 必须与整帧重绘逐像素一致");
    }
}
