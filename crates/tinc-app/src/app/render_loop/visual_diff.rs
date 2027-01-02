//! 顶栏、Agent 侧栏与设置页的行级视觉签名收集与差分提交（纯算法位于 `app/visual_diff.rs`）。

use crate::app::*;
use crate::app::visual_diff::{VisualHasher, VisualRow};
use super::settings_damage::PartialScope;

impl TincApp {
    /// 收集顶栏各标签的视觉签名（几何 + 每标签 hash，写入复用缓冲）；布局几何未就绪时返回 `None`。
    fn collect_header_visual_rows(&self, out: &mut Vec<VisualRow>) -> Option<u64> {
        out.clear();
        let tabs = &self.tabs_state.tabs;
        let tab_rects = &self.tabs_state.header_state.tab_rects;
        if tabs.len() != tab_rects.len() || tabs.is_empty() {
            return None;
        }
        if self.tabs_state.search_state.rename.is_some() {
            return None;
        }
        let win_w = self.window_host.window_geometry.window_size.0;
        let header_strip = Rect::new(0.0, 0.0, win_w, HEADER_HEIGHT);
        let clip = self
            .tabs_state
            .header_state
            .tab_area
            .intersect(header_strip);
        let hover = self.tabs_state.header_state.hover_state.hover;
        let mut geom = VisualHasher::new(0x4844_525f_4745_4f4d);
        geom.rect(header_strip)
            .rect(self.header_rect())
            .rect(self.tabs_state.header_state.tab_area)
            .f32(self.tabs_state.header_state.tab_scroll)
            .f32(self.theme_state.fonts.ui)
            .u64(self.tabs_state.active as u64)
            .bool(self.per_pixel_transparent())
            .u64(std::sync::Arc::as_ptr(&self.theme_state.palette) as usize as u64)
            .bool(crate::i18n::is_en());
        out.reserve(tabs.len());
        for (i, tab) in tabs.iter().enumerate() {
            let meta = self.tab_header_meta(tab.id);
            let snap = self.pane_agent_snapshot(tab.id);
            let heading = if !tab.name.is_empty() {
                tab.name.as_str()
            } else {
                let agent = snap.and_then(|s| s.agent_name.as_deref());
                crate::app::agent_panel::resolve_agent_pane_heading(agent, &tab.title, tab.label())
            };
            let badge_count = meta.map_or(0, |m| m.agent_badges.len());
            geom.u64(u64::from(tab.id))
                .rect(tab_rects[i])
                .str(heading)
                .u64(badge_count as u64);

            let mut h = VisualHasher::new(0x5441_425f_524f_5700);
            h.u64(u64::from(tab.id))
                .u64(i as u64)
                .bool(i == self.tabs_state.active)
                .bool(self.is_tab_pinned(i))
                .bool(tab.ended.is_some())
                .str(heading);
            if let Some(env) = self.tab_session_env_name(tab) {
                h.u8(1).str(env);
            } else {
                h.u8(0);
            }
            h.bool(matches!(
                hover,
                Some(HeaderHit::Tab(j) | HeaderHit::Close(j) | HeaderHit::Unpin(j)) if j == i
            ));
            h.u8(self.tab_number_hint(i).map_or(0, |c| c as u8));
            if let Some((id, field)) = self.tabs_state.search_state.rename.as_deref() {
                if *id == tab.id {
                    h.u8(1).str(field.text());
                } else {
                    h.u8(0);
                }
            } else {
                h.u8(0);
            }
            if let Some(meta) = meta {
                h.u8(1).u32(meta.agent_badges.len() as u32);
                for badge in &meta.agent_badges {
                    hash_agent_icon(&mut h, &badge.icon);
                    h.u8(badge.visual_state as u8);
                }
                h.u8(meta.visual_state.map(|s| s as u8).unwrap_or(u8::MAX));
            } else {
                h.u8(0);
            }
            h.u8(crate::app::ipc_ops::group_effective_mark(tab)
                .map(|m| m as u8)
                .unwrap_or(u8::MAX));
            if let Some(snap) = snap {
                h.u8(1).u8(snap.progress.unwrap_or(u8::MAX));
            } else {
                h.u8(0);
            }
            let rect = tab_rects[i].inset(-1.0, -1.0).intersect(clip);
            out.push(VisualRow {
                rect,
                hash: h.finish(),
            });
        }
        Some(geom.finish())
    }

    /// 收集左侧 Agent 侧栏可见行的视觉签名（写入复用缓冲）；布局未稳定/浮层动画中返回 `None`。
    fn collect_sidebar_visual_rows(
        &mut self,
        out: &mut Vec<VisualRow>,
    ) -> Option<u64> {
        out.clear();
        let visible_w = self.agent_sidebar_visible_w();
        if visible_w <= 0.0 {
            return Some(0);
        }
        let win_h = self.window_host.window_geometry.window_size.1.max(0.0);
        let panel = self.agent_sidebar_card_rect()?;
        let clip = panel.intersect(Rect::new(0.0, 0.0, visible_w, win_h));
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return Some(0);
        }
        self.ensure_agent_panel_entries();
        let picking_target = self.tabs_state.agent_panel.pending_payload.is_some();
        let list_top = if picking_target {
            HEADER_HEIGHT + crate::theme::SIDEBAR_HEADER + 6.0
        } else {
            HEADER_HEIGHT
        };
        let list_rect = Rect::new(
            panel.x + 6.0,
            list_top,
            (panel.w - 12.0).max(60.0),
            (panel.bottom() - list_top - 8.0).max(40.0),
        );
        let list_clip = list_rect.intersect(clip);
        let entries = &self.tabs_state.agent_panel.cached_entries;
        let mut geom = VisualHasher::new(0x5349_4445_5f47_454f);
        geom.rect(panel)
            .rect(clip)
            .rect(list_rect)
            .f32(self.tabs_state.agent_panel.scroll)
            .bool(picking_target)
            .u64(entries.len() as u64)
            .f32(self.theme_state.fonts.ui)
            .f32(self.theme_state.fonts.ui_small)
            .u64(std::sync::Arc::as_ptr(&self.theme_state.palette) as usize as u64)
            .bool(crate::i18n::is_en());
        for entry in entries {
            geom.u64(u64::from(entry.pane_id)).u64(entry.tab_idx as u64);
        }
        let hover = self.tabs_state.agent_panel.hover;
        let keyboard_focus = !picking_target && self.focus == Focus::AgentPanel;
        out.reserve(entries.len());
        let mut y = list_rect.y - self.tabs_state.agent_panel.scroll;
        for (idx, entry) in entries.iter().enumerate() {
            let row = Rect::new(
                list_rect.x,
                y,
                list_rect.w,
                crate::app::agent_panel::AGENT_PANEL_ROW_H,
            );
            y += crate::app::agent_panel::AGENT_PANEL_ROW_H
                + crate::app::agent_panel::AGENT_PANEL_ROW_GAP;
            if row.bottom() <= list_rect.y || row.y >= list_rect.bottom() {
                continue;
            }
            let row_hovered = matches!(
                hover,
                Some(
                    crate::app::agent_panel::AgentPanelHit::Row(id)
                        | crate::app::agent_panel::AgentPanelHit::SendTarget(id)
                        | crate::app::agent_panel::AgentPanelHit::Approve(id)
                ) if id == entry.pane_id
            );
            let in_selection =
                idx == self.tabs_state.agent_panel.selected && (picking_target || keyboard_focus);
            let mut h = VisualHasher::new(0x4147_454e_545f_524f);
            h.u64(u64::from(entry.pane_id))
                .u64(entry.tab_idx as u64)
                .bool(entry.is_active)
                .bool(entry.ended)
                .bool(entry.has_agent)
                .str(&entry.heading)
                .u8(entry.visual_state as u8)
                .u8(entry.mark.map(|m| m as u8).unwrap_or(u8::MAX))
                .u8(entry.status_kind.map(|k| k as u8).unwrap_or(u8::MAX))
                .u8(entry.progress.unwrap_or(u8::MAX))
                .bool(in_selection)
                .bool(keyboard_focus)
                .bool(self.window_host.flags.focused && self.focus == Focus::AgentPanel)
                .bool(row_hovered)
                .bool(picking_target)
                .bool(self.is_pane_locked(entry.pane_id))
                .bool(self.is_approve_cooling_down(entry.pane_id));
            if let Some(env) = entry.env_name {
                h.u8(1).str(env);
            } else {
                h.u8(0);
            }
            if let Some(icon) = entry.agent_icon.as_ref() {
                h.u8(1);
                hash_agent_icon(&mut h, icon);
            } else {
                h.u8(0);
            }
            let rect = row.inset(-1.0, -1.0).intersect(list_clip);
            out.push(VisualRow {
                rect,
                hash: h.finish(),
            });
        }
        Some(geom.finish())
    }

    /// 收集设置页可见通用设置行的视觉签名（写入复用缓冲）；页面/布局未就绪或不支持差分时返回 `None`。
    fn collect_settings_visual_rows(
        &self,
        out: &mut Vec<VisualRow>,
    ) -> Option<u64> {
        out.clear();
        if !crate::view::settings_visual_diff_supported(self) {
            return None;
        }
        let layout = crate::view::settings_layout_geom(self);
        if self.runtime_caches.render_cache.settings_row_layout_geom != Some(layout) {
            return None;
        }
        let stored = &self.runtime_caches.render_cache.settings_row_rects;
        let mut geom = VisualHasher::new(0x5345_5454_4449_4646);
        geom.u64(layout);
        out.reserve(stored.len());
        for &(key, rect) in stored {
            geom.u32(key as u32).rect(rect);
            out.push(VisualRow {
                rect,
                hash: crate::view::settings_row_state_hash(self, key),
            });
        }
        Some(geom.finish())
    }

    /// 在非 PTY 整帧绘制完成后同步刷新行级视觉差分基准，消除下次状态变化时的冷启动整帧。
    pub(super) fn prime_visual_diff_after_full_frame(&mut self) {
        let scope = self.partial_scope();
        let mut scratch =
            std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
        if scope != PartialScope::MainWindow {
            if let Some(geom) = self.collect_settings_visual_rows(&mut scratch) {
                self.runtime_caches
                    .render_cache
                    .visual_diff
                    .settings
                    .prime_from(geom, &mut scratch);
            } else {
                self.runtime_caches
                    .render_cache
                    .visual_diff
                    .settings
                    .invalidate();
            }
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            return;
        }
        if self.has_blocking_overlay_for_partial_damage() {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.runtime_caches.render_cache.visual_diff.invalidate();
            return;
        }
        if let Some(geom) = self.collect_header_visual_rows(&mut scratch) {
            self.runtime_caches
                .render_cache
                .visual_diff
                .header
                .prime_from(geom, &mut scratch);
        } else {
            self.runtime_caches
                .render_cache
                .visual_diff
                .header
                .invalidate();
        }
        if let Some(geom) = self.collect_sidebar_visual_rows(&mut scratch) {
            self.runtime_caches
                .render_cache
                .visual_diff
                .sidebar
                .prime_from(geom, &mut scratch);
        } else {
            self.runtime_caches
                .render_cache
                .visual_diff
                .sidebar
                .invalidate();
        }
        self.runtime_caches.render_cache.visual_diff.scratch = scratch;
    }

    /// 提交行级视觉差分结果：几何变化或溢出整帧时回退并标记 primed；局部变化按脏区排入。
    fn commit_visual_diff(&mut self, geometry_ok: bool, combined: frame_damage::FrameDamage) {
        if !geometry_ok {
            self.request_redraw_with(perf::RedrawCause::Timer);
            self.runtime_caches.render_cache.visual_diff.mark_primed();
            return;
        }
        match combined {
            frame_damage::FrameDamage::Partial(rects) if !rects.is_empty() => {
                self.request_damage_rects(rects.as_slice());
                self.runtime_caches.render_cache.visual_diff.mark_primed();
            }
            frame_damage::FrameDamage::Partial(_) | frame_damage::FrameDamage::None => {}
            frame_damage::FrameDamage::Full => {
                self.request_redraw_with(perf::RedrawCause::Timer);
                self.runtime_caches.render_cache.visual_diff.mark_primed();
            }
        }
    }

    /// 尝试用顶栏/侧栏或设置页行级视觉差分替代整帧重绘。
    pub(crate) fn try_queue_visual_diff(&mut self) {
        let scope = self.partial_scope();
        if scope != PartialScope::MainWindow {
            if self.partial_blocked_for_scope() {
                self.request_redraw_with(perf::RedrawCause::Timer);
                return;
            }
            let mut scratch =
                std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
            let Some(settings_geom) = self.collect_settings_visual_rows(&mut scratch) else {
                self.runtime_caches.render_cache.visual_diff.scratch = scratch;
                self.request_redraw_with(perf::RedrawCause::Timer);
                return;
            };
            let mut combined = frame_damage::FrameDamage::None;
            let geometry_ok = self
                .runtime_caches
                .render_cache
                .visual_diff
                .settings
                .diff_from(settings_geom, &mut scratch, &mut combined);
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            if geometry_ok
                && scope == PartialScope::SettingsOverlay
                && let frame_damage::FrameDamage::Partial(rects) = &combined
                && rects.iter().any(|rect| !self.settings_overlay_rect_allowed(*rect))
            {
                combined.mark_full();
            }
            self.commit_visual_diff(geometry_ok, combined);
            return;
        }
        if self.has_blocking_overlay_for_partial_damage() {
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        }
        let mut scratch =
            std::mem::take(&mut self.runtime_caches.render_cache.visual_diff.scratch);
        let Some(header_geom) = self.collect_header_visual_rows(&mut scratch) else {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        };
        let mut combined = frame_damage::FrameDamage::None;
        let header_ok = self
            .runtime_caches
            .render_cache
            .visual_diff
            .header
            .diff_from(header_geom, &mut scratch, &mut combined);
        let Some(sidebar_geom) = self.collect_sidebar_visual_rows(&mut scratch) else {
            self.runtime_caches.render_cache.visual_diff.scratch = scratch;
            self.request_redraw_with(perf::RedrawCause::Timer);
            return;
        };
        let sidebar_ok = self
            .runtime_caches
            .render_cache
            .visual_diff
            .sidebar
            .diff_from(sidebar_geom, &mut scratch, &mut combined);
        self.runtime_caches.render_cache.visual_diff.scratch = scratch;
        self.commit_visual_diff(header_ok && sidebar_ok, combined);
    }
}

fn hash_agent_icon(
    h: &mut VisualHasher,
    icon: &crate::app::agent_panel::AgentBadgeIcon,
) {
    use crate::app::agent_panel::AgentBadgeIcon;
    match icon {
        AgentBadgeIcon::Builtin(kind) => {
            h.u8(0).u32(*kind as u32);
        }
        AgentBadgeIcon::Custom(name) => {
            h.u8(1).str(name);
        }
    }
}
