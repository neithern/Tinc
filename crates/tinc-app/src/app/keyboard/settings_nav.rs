//! 设置页键盘导航（焦点循环、边界自动滚动、翻页与回车激活）。

use crate::app::*;

/// 设置页键盘导航是否应在当前焦点下让位给 IME：文本输入框正在组字时，
/// Tab / 方向键 / Enter 等交给字段与输入法处理，避免导航抢键清空 `field_preedit`。
pub(super) fn settings_keyboard_nav_yields_to_ime(focus: Focus, field_preedit: &str) -> bool {
    matches!(focus, Focus::SettingsField(_)) && !field_preedit.is_empty()
}

/// 该设置命中项是否随正文滚动（导航栏 / 搜索框 / 配置按钮等固定 chrome 不参与）。
fn settings_keyboard_hit_is_scrollable(hit: settings::Hit) -> bool {
    !matches!(
        hit,
        settings::Hit::Close
            | settings::Hit::Backdrop
            | settings::Hit::Search
            | settings::Hit::Page(_)
            | settings::Hit::OpenConfig
            | settings::Hit::Card
    )
}

/// 计算把键盘焦点保持在视口内并为相邻方向露出后续项的滚动目标。
/// 前向把当前项移到正文顶部附近，后向移到底部附近；同时受 `max_scroll` 限制。
fn settings_keyboard_scroll_target(
    rect: Rect,
    body_top: f32,
    body_bottom: f32,
    scroll: f32,
    max_scroll: f32,
    forward: bool,
) -> f32 {
    if forward {
        let max_delta = (max_scroll - scroll).max(0.0);
        if max_delta <= 0.5 {
            return scroll;
        }
        let desired = rect.y - body_top;
        let delta = if desired > 1.0 {
            desired
        } else {
            (rect.h * 0.5).max(12.0)
        };
        (scroll + delta.min(max_delta)).min(max_scroll)
    } else {
        if scroll <= 0.5 {
            return scroll;
        }
        let desired = body_bottom - rect.bottom();
        let delta = if desired > 1.0 {
            desired
        } else {
            (rect.h * 0.5).max(12.0)
        };
        (scroll - delta.min(scroll)).max(0.0)
    }
}

impl TincApp {
    /// 当前设置页键盘导航是否生效（文本输入框仍由字段处理，不抢方向键/Enter）。
    pub(super) fn settings_keyboard_nav_active(&self) -> bool {
        self.settings.open
            && self.settings.keyboard_hit.is_some()
            && !matches!(self.focus, Focus::SettingsField(_) | Focus::ShortcutRecord)
    }

    /// 将文本字段焦点映射为对应的设置命中项，供 Tab 从输入框无缝进入键盘导航。
    pub(super) fn settings_field_focus_hit(&self) -> Option<settings::Hit> {
        match self.focus {
            Focus::SettingsField(field) => Some(field.hit()),
            _ => None,
        }
    }

    /// 在可操作的命中项之间循环键盘焦点；到可见边界且还有滚动余量时先滚动正文并保留
    /// 当前焦点（下一次 Tab/方向键即可进入新露出的项）。搜索态只循环结果命中项。
    pub(super) fn cycle_settings_keyboard_focus(
        &mut self,
        forward: bool,
        hint: Option<settings::Hit>,
    ) {
        let search_results_only = self.settings.searching();
        let mut choices: Vec<settings::Hit> = Vec::new();
        for &(_, hit) in &self.settings.hits {
            if settings::is_keyboard_navigable(hit)
                && (!search_results_only || settings::is_keyboard_result_hit(hit))
                && !choices.contains(&hit)
            {
                choices.push(hit);
            }
        }
        if choices.is_empty() {
            self.settings.keyboard_hit = None;
            return;
        }
        // 文本输入框仍是当前焦点时以其对应的命中项为准，忽略之前可能残留的键盘焦点。
        let current = hint
            .or(self.settings.keyboard_hit)
            .and_then(|hit| choices.iter().position(|choice| *choice == hit));
        // 到可见项边界且正文还能滚动时，先把当前焦点移到视口边缘附近以露出后续项；
        // 下一次 Tab / ↑↓ 即可进入新出现的控件，而不是跳回导航栏。
        if let Some(index) = current {
            let current_hit = choices[index];
            let has_content_in_direction = if forward {
                choices[index + 1..]
                    .iter()
                    .any(|hit| settings_keyboard_hit_is_scrollable(*hit))
            } else {
                choices[..index]
                    .iter()
                    .any(|hit| settings_keyboard_hit_is_scrollable(*hit))
            };
            if !has_content_in_direction
                && settings_keyboard_hit_is_scrollable(current_hit)
                && self.scroll_settings_keyboard_focus(forward)
            {
                return;
            }
        }
        if let Some(next) = settings::step_keyboard_index(current, choices.len(), forward) {
            self.settings.keyboard_hit = Some(choices[next]);
        }
    }

    /// 设置正文的可见纵向范围（复用设置视图共享几何，覆盖独立窗口圆角主列表与浮层卡片）。
    fn settings_body_y_bounds(&self) -> (f32, f32) {
        crate::view::settings_body_y_bounds(self)
    }

    /// 在键盘焦点位于正文边界时滚动设置正文；返回是否实际发生了滚动。
    fn scroll_settings_keyboard_focus(&mut self, forward: bool) -> bool {
        let Some(hit) = self.settings.keyboard_hit else {
            return false;
        };
        let Some(&(rect, _)) = self.settings.hits.iter().find(|(_, h)| *h == hit) else {
            return false;
        };
        let (top, bottom) = self.settings_body_y_bounds();
        let target = settings_keyboard_scroll_target(
            rect,
            top,
            bottom,
            self.settings.scroll,
            self.settings.max_scroll,
            forward,
        );
        if (target - self.settings.scroll).abs() <= 0.5 {
            return false;
        }
        self.settings.scroll = target;
        true
    }

    /// PageUp/PageDown：滚动一屏正文，并保留/重定位键盘焦点，避免滚动后焦点丢失。
    pub(super) fn scroll_settings_keyboard_page(&mut self, forward: bool) {
        let old_scroll = self.settings.scroll;
        let delta = if forward { 240.0 } else { -240.0 };
        let next = (old_scroll + delta).clamp(0.0, self.settings.max_scroll);
        let moved = next - old_scroll;
        if moved.abs() <= 0.5 {
            return;
        }
        self.settings.scroll = next;
        let Some(current) = self.settings.keyboard_hit else {
            return;
        };
        if !settings_keyboard_hit_is_scrollable(current) {
            return;
        }
        let (top, bottom) = self.settings_body_y_bounds();
        let visible_after_scroll = |rect: Rect| {
            let y = rect.y - moved;
            y < bottom - 0.5 && y + rect.h > top + 0.5
        };
        if self
            .settings
            .hits
            .iter()
            .any(|(rect, hit)| *hit == current && visible_after_scroll(*rect))
        {
            return;
        }
        let mut best: Option<(f32, settings::Hit)> = None;
        for &(rect, hit) in &self.settings.hits {
            if !settings_keyboard_hit_is_scrollable(hit) || !visible_after_scroll(rect) {
                continue;
            }
            let y = rect.y - moved;
            if best.is_none_or(|(best_y, _)| if forward { y < best_y } else { y > best_y }) {
                best = Some((y, hit));
            }
        }
        self.settings.keyboard_hit = best.map(|(_, hit)| hit);
    }

    /// 用当前命中项复用鼠标点击后的效果分发，确保键盘与鼠标走同一套设置操作；
    /// 键盘路径不伪造鼠标 Pressed，避免写入 `pointer.drag` / 点击计数。
    pub(super) fn activate_settings_keyboard_focus(&mut self, hit: settings::Hit) -> bool {
        if !self.settings.hits.iter().any(|(_, candidate)| *candidate == hit) {
            return false;
        }
        // 键盘激活与鼠标左键点击共用命中后的效果分发，但不伪造鼠标 Pressed：
        // 不调用 `next_click_count`，也不进入 `click_field` 写入 `pointer.drag = Drag::Field`。
        self.dismiss_tooltip();
        if settings::is_keyboard_navigable(hit) {
            self.settings.keyboard_hit = Some(hit);
        }
        self.apply_settings_hit_effect(hit, None);
        true
    }
}

#[cfg(test)]
mod settings_keyboard_ime_tests {
    use super::{
        settings_keyboard_hit_is_scrollable, settings_keyboard_nav_yields_to_ime,
        settings_keyboard_scroll_target,
    };
    use crate::app::Focus;
    use cpui_render::Rect;

    #[test]
    fn settings_keyboard_nav_yields_to_ime_only_for_composing_text_fields() {
        for focus in [
            Focus::SettingsField(crate::app::settings::SettingsTextField::Search),
            Focus::SettingsField(crate::app::settings::SettingsTextField::AgentExtraArgs),
            Focus::SettingsField(crate::app::settings::SettingsTextField::TerminalFontFeatures),
        ] {
            assert!(settings_keyboard_nav_yields_to_ime(focus, "ni"));
            assert!(!settings_keyboard_nav_yields_to_ime(focus, ""));
        }
        for focus in [
            Focus::Terminal,
            Focus::ShortcutRecord,
            Focus::AgentPanel,
            Focus::Find,
        ] {
            assert!(!settings_keyboard_nav_yields_to_ime(focus, "ni"));
        }
    }

    #[test]
    fn settings_keyboard_scroll_target_brings_focus_to_viewport_edge() {
        let rect = Rect::new(0.0, 400.0, 100.0, 40.0);
        // 前向：把焦点顶部滚到正文顶部（52），并受 max_scroll 限制。
        assert_eq!(
            settings_keyboard_scroll_target(rect, 52.0, 560.0, 0.0, 1000.0, true),
            348.0
        );
        assert_eq!(
            settings_keyboard_scroll_target(rect, 52.0, 560.0, 0.0, 100.0, true),
            100.0
        );
        assert_eq!(
            settings_keyboard_scroll_target(rect, 52.0, 560.0, 100.0, 100.0, true),
            100.0
        );

        // 后向：把焦点底部滚到正文底部附近；滚动到顶后不能继续上滚。
        let lower = Rect::new(0.0, 300.0, 100.0, 40.0);
        assert_eq!(
            settings_keyboard_scroll_target(lower, 52.0, 560.0, 500.0, 1000.0, false),
            280.0
        );
        assert_eq!(
            settings_keyboard_scroll_target(lower, 52.0, 560.0, 0.0, 1000.0, false),
            0.0
        );

        // 已贴边时用半个可见高度回退，保证当前项仍留有可见部分以继续接收焦点。
        let edge = Rect::new(0.0, 52.0, 100.0, 40.0);
        assert_eq!(
            settings_keyboard_scroll_target(edge, 52.0, 560.0, 0.0, 500.0, true),
            20.0
        );
    }

    #[test]
    fn settings_keyboard_scroll_classification_keeps_chrome_fixed() {
        assert!(!settings_keyboard_hit_is_scrollable(
            crate::app::settings::Hit::Search
        ));
        assert!(!settings_keyboard_hit_is_scrollable(
            crate::app::settings::Hit::Page(crate::app::settings::Page::Agent)
        ));
        assert!(!settings_keyboard_hit_is_scrollable(
            crate::app::settings::Hit::OpenConfig
        ));
        assert!(settings_keyboard_hit_is_scrollable(
            crate::app::settings::Hit::CopyOnSelect
        ));
        assert!(settings_keyboard_hit_is_scrollable(
            crate::app::settings::Hit::InlineAgentContinue
        ));
    }
}
