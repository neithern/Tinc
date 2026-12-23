//! 跨窗口状态持久化与配置/快捷键/搜索历史同步。

use std::collections::BTreeSet;
use std::sync::Arc;

use winc_config::{Config, Json};

use crate::app::hc::HcConfig;
use crate::app::settings::TincPrefs;

#[cfg(target_os = "macos")]
use super::TincEvent;
use super::TincShell;
#[cfg(target_os = "macos")]
use crate::app::NoticeLevel;
use crate::app::state::{SavedWindow, SharedUiState, TincState};

impl TincShell {
    /// 汇总当前所有普通窗口状态与焦点索引并写回 `state.json`（运行期防抖保存）。
    pub(super) fn save_all_windows(&mut self) {
        self.persist_windows_state(crate::app::tabs::SnapshotMode::Runtime);
    }

    /// 采集所有终端窗口（普通窗口、未恢复的错峰窗口队列与下拉终端）的完整持久化状态。
    fn collect_windows_state(&mut self, mode: crate::app::tabs::SnapshotMode) -> Option<TincState> {
        let has_open_normal = self.windows.iter().any(super::WindowSlot::is_open_normal);
        let mut saved = Vec::new();
        let mut quick = None;
        let mut focused = 0usize;
        for slot in &mut self.windows {
            if slot.app.flags.is_settings_window {
                continue;
            }
            // 仍有其他普通窗口打开时跳过正在关闭的窗口；若全部窗口都在退出，则完整采集它们（含下拉终端）。
            if has_open_normal && slot.app.flags.should_close {
                continue;
            }
            if slot.app.flags.is_quick_terminal {
                if let Some(snapshot) = slot.app.snapshot_window(mode)
                    && !snapshot.tabs.is_empty()
                {
                    quick = Some(snapshot);
                }
                continue;
            }
            if let Some(snapshot) = slot.app.snapshot_window(mode) {
                if self.focused_key == Some(slot.key) {
                    focused = saved.len();
                }
                saved.push(snapshot);
            }
        }
        // 尚有错峰排队等待恢复的后台窗口时一并保留到保存快照中，防止中途保存或退出导致未恢复窗口丢失。
        if !self.pending_windows.is_empty() {
            saved.extend(self.pending_windows.iter().cloned());
        }
        if quick.is_none() {
            // 下拉终端窗口尚未创建（或已无标签）时沿用上次保存的快照，避免被覆盖丢失。
            quick = self.quick_saved.clone();
        } else {
            self.quick_saved = quick.clone();
        }
        build_state_for_save(
            saved,
            focused,
            quick,
            self.shared_state.clone(),
            &self.recorded_version,
            TincState::load,
        )
    }

    /// 采集并落盘当前全部窗口、标签页与窗格状态到 `state.json`。
    pub(super) fn persist_windows_state(&mut self, mode: crate::app::tabs::SnapshotMode) {
        if let Some(state) = self.collect_windows_state(mode) {
            state.save();
        }
    }

    pub(super) fn sync_config_from(&mut self, from_key: u32) {
        let Some((
            config,
            prefs,
            hc_config,
            from_hc_available,
            from_hc_probed,
            from_agents,
            sync_agents,
            source_has_renderer,
        )) = self.slot(from_key).map(|s| {
            let agents = s.app.settings.installed_agents.clone();
            let sync_agents = s.app.probes.agents_probed
                && s.app.probes.agents_probe_started_at.is_none()
                && self.installed_agents.as_ref() != Some(&agents);
            (
                s.app.config.clone(),
                s.app.prefs.clone(),
                s.app.hc_runtime.config.clone(),
                s.app.hc_runtime.available,
                s.app.probes.connect_probed || s.app.settings.hc_bin_path.is_some(),
                agents,
                sync_agents,
                s.app.window_host.renderer.is_some(),
            )
        }) else {
            return;
        };
        if sync_agents {
            self.installed_agents = Some(from_agents.clone());
        }
        // 以当前外壳快照为基线做字段级合并：其他窗口在源事件到达前改过的不同字段不能被
        // 源窗口的整对象配置覆盖。冲突字段保留当前（通常是刚发来配置的源窗口）的值。
        let baseline_config = self.config.clone();
        let source_config = (*config).clone();
        let mut merged_config = source_config.clone();
        for slot in &self.windows {
            if slot.key != from_key
                && let Some(merged) =
                    merge_config(&baseline_config, &merged_config, slot.app.config.as_ref())
            {
                merged_config = merged;
            }
        }
        let config_widened = merged_config != source_config;
        // 偏好与 hc 配置同样按字段合并，避免两个窗口分别修改快捷键/下拉终端等参数时互相覆盖。
        let baseline_prefs = self.prefs.clone();
        let baseline_hc = self.hc_config.clone();
        let mut merged_prefs = prefs.clone();
        let mut merged_hc = hc_config.clone();
        for slot in &self.windows {
            if slot.key != from_key
                && let Some((next_prefs, next_hc)) = merge_prefs_and_hc(
                    &baseline_prefs,
                    &baseline_hc,
                    &merged_prefs,
                    &merged_hc,
                    &slot.app.prefs,
                    &slot.app.hc_runtime.config,
                )
            {
                merged_prefs = next_prefs;
                merged_hc = next_hc;
            }
        }
        let prefs_widened = merged_prefs != prefs || merged_hc != hc_config;
        let mut prefs = merged_prefs;
        let hc_config = merged_hc;
        let merged_check_secs = self
            .prefs
            .last_update_check_secs
            .max(prefs.last_update_check_secs);
        prefs.last_update_check_secs = merged_check_secs;
        let hotkey_changed = self.prefs.quick_terminal_hotkey != prefs.quick_terminal_hotkey;
        let shortcuts_changed = self.prefs.shortcuts != prefs.shortcuts || hotkey_changed;
        let old_quick_chord = self
            .shortcuts
            .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
        let auto_update_enabled_now = !self.prefs.auto_check_updates && prefs.auto_check_updates;
        let language_changed = self.config.language != merged_config.language;
        self.config = merged_config.clone();
        self.prefs = prefs.clone();
        if shortcuts_changed {
            self.shortcuts = Arc::new(crate::app::shortcuts::ShortcutMap::from_prefs(&self.prefs));
        }
        let new_quick_chord = self
            .shortcuts
            .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
        let hc_config_changed = self.hc_config != hc_config;
        self.hc_config = hc_config.clone();
        if hc_config_changed {
            self.hc_available = crate::app::hc::is_available(&self.hc_config);
            self.hc_probed = true;
        } else if from_hc_probed && (!self.hc_probed || self.hc_available != from_hc_available) {
            self.hc_available = from_hc_available;
            self.hc_probed = true;
        }
        let hc_avail_sync = self.hc_probed.then_some(self.hc_available);
        if auto_update_enabled_now {
            self.auto_update_not_before = std::time::Instant::now();
        }
        if language_changed {
            crate::i18n::apply_choice(merged_config.language.as_ref());
            #[cfg(target_os = "macos")]
            {
                crate::macos::sync_apple_languages(
                    merged_config
                        .language
                        .as_ref()
                        .unwrap_or(&winc_i18n::LocaleChoice::Auto),
                );
                crate::macos::rebuild_menus();
            }
        }
        #[cfg(target_os = "macos")]
        if shortcuts_changed {
            crate::macos::update_menu_shortcuts(Arc::clone(&self.shortcuts));
        }
        #[cfg(target_os = "macos")]
        let quick_hotkey_err = if new_quick_chord != old_quick_chord {
            crate::macos::update_quick_hotkey(new_quick_chord).err()
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (hotkey_changed, old_quick_chord, new_quick_chord);
        for slot in &mut self.windows {
            if language_changed
                && slot.app.flags.is_settings_window
                && let Some(window) = &slot.app.window_host.window
            {
                window.set_title(crate::i18n::tr("设置", "Settings"));
            }
            if slot.key != from_key {
                slot.app.adopt_synced_config(
                    merged_config.clone(),
                    source_has_renderer && !config_widened,
                );
                slot.app.adopt_prefs(prefs.clone());
                slot.app.adopt_hc_config(hc_config.clone(), hc_avail_sync);
                if sync_agents {
                    slot.app.adopt_installed_agents(from_agents.clone());
                }
            } else {
                if config_widened {
                    slot.app.adopt_synced_config(merged_config.clone(), false);
                }
                if prefs_widened {
                    slot.app.adopt_prefs(prefs.clone());
                    slot.app.adopt_hc_config(hc_config.clone(), hc_avail_sync);
                }
                if slot.app.prefs.last_update_check_secs < merged_check_secs {
                    slot.app.prefs.last_update_check_secs = merged_check_secs;
                }
            }
            if shortcuts_changed {
                slot.app.adopt_shortcuts(Arc::clone(&self.shortcuts));
            }
            #[cfg(target_os = "macos")]
            let _ = self
                .proxy
                .send_event(TincEvent::RepositionTrafficLights(slot.key));
        }
        #[cfg(target_os = "macos")]
        if let Some(status) = quick_hotkey_err {
            let target_app = if let Some(idx) = self.windows.iter().position(|s| s.key == from_key)
            {
                Some(&mut self.windows[idx].app)
            } else {
                self.target_window_mut()
            };
            if let Some(app) = target_app {
                app.show_notice_level(
                    NoticeLevel::Warning,
                    crate::i18n::tr_fmt!(
                        "全局快捷键注册失败（错误码 {status}），可能已被系统或其他应用占用",
                        "Failed to register global shortcut (code {status}); it may already be in use by the system or another app"
                    ),
                );
            }
        }
    }

    pub(super) fn sync_search_history_from(&mut self, from_key: u32) {
        let Some(shared) = self.slot(from_key).map(|s| SharedUiState {
            search_history: s.app.shared_history.search_history.clone(),
            recent_remotes: s.app.shared_history.recent_remotes.clone(),
        }) else {
            return;
        };
        self.shared_state = shared.clone();
        for slot in &mut self.windows {
            if slot.key != from_key {
                slot.app.adopt_search_history(shared.search_history.clone());
                slot.app.shared_history.recent_remotes = shared.recent_remotes.clone();
            }
        }
        self.save_all_windows();
    }
}

/// 把 `target` 相对 `base` 的改动合并进 `current`：只有 target 改了而 current 没改的字段才接受 target；
/// 同一字段双方都改时保留 current（通常是刚发来配置的源窗口），对象逐层合并以保留同节里的不同子项。
fn merge_config(base: &Config, current: &Config, target: &Config) -> Option<Config> {
    if target == base || current == target {
        return Some(current.clone());
    }
    let (Json::Object(base_json), Json::Object(current_json), Json::Object(target_json)) =
        (Json::parse(&base.to_json())?, Json::parse(&current.to_json())?, Json::parse(&target.to_json())?)
    else {
        return Some(current.clone());
    };
    let merged = merge_json_value(
        Some(&Json::Object(base_json)),
        Some(&Json::Object(current_json)),
        Some(&Json::Object(target_json)),
    )?;
    let (config, problems) = Config::parse(&merged.compact());
    problems.is_empty().then_some(config)
}

/// 以 `base` 为基线，把 source `current` 与目标 `target` 的偏好/hc 改动按字段合并；用于同一 `tinc` 节。
fn merge_prefs_and_hc(
    base: &TincPrefs,
    base_hc: &HcConfig,
    current: &TincPrefs,
    current_hc: &HcConfig,
    target: &TincPrefs,
    target_hc: &HcConfig,
) -> Option<(TincPrefs, HcConfig)> {
    let base_json = Json::parse(&base.to_json_string_with_hc(base_hc))?;
    let current_json = Json::parse(&current.to_json_string_with_hc(current_hc))?;
    let target_json = Json::parse(&target.to_json_string_with_hc(target_hc))?;
    let merged = merge_json_value(Some(&base_json), Some(&current_json), Some(&target_json))?;
    let text = format!("{{\"tinc\":{}}}", merged.compact());
    Some(TincPrefs::from_config_json_str_with_hc(&text))
}

fn merge_json_value(base: Option<&Json>, current: Option<&Json>, target: Option<&Json>) -> Option<Json> {
    if current == target {
        return current.cloned();
    }
    if current == base {
        return target.cloned();
    }
    if target == base {
        return current.cloned();
    }
    match (current, target) {
        (Some(Json::Object(current_obj)), Some(Json::Object(target_obj))) => {
            let base_obj = match base {
                Some(Json::Object(map)) => Some(map),
                _ => None,
            };
            let keys: BTreeSet<&String> = current_obj
                .keys()
                .chain(target_obj.keys())
                .chain(base_obj.into_iter().flat_map(|map| map.keys()))
                .collect();
            let mut merged = std::collections::BTreeMap::new();
            for key in keys {
                if let Some(value) = merge_json_value(
                    base_obj.and_then(|map| map.get(key)),
                    current_obj.get(key),
                    target_obj.get(key),
                ) {
                    merged.insert(key.clone(), value);
                }
            }
            Some(Json::Object(merged))
        }
        _ => current.cloned(),
    }
}

/// 汇总待落盘的 `TincState`；当普通窗口列表为空且存在下拉终端快照时，保留已有磁盘状态中的
/// `windows` 与 `focused`，仅更新 `quick_terminal` 与 `shared_state`，避免清空普通窗口快照。
pub(super) fn build_state_for_save(
    saved: Vec<SavedWindow>,
    focused: usize,
    quick: Option<SavedWindow>,
    shared_state: SharedUiState,
    recorded_version: &str,
    load_existing: impl FnOnce() -> TincState,
) -> Option<TincState> {
    if saved.is_empty() {
        let quick = quick?;
        let mut existing = load_existing();
        if super::check_version_upgrade(existing.last_version.as_deref(), recorded_version).1 {
            existing.last_version = Some(recorded_version.to_owned());
        }
        existing.quick_terminal = Some(quick);
        existing.search_history = shared_state.search_history;
        existing.recent_remotes = shared_state.recent_remotes;
        return Some(existing);
    }
    Some(TincState {
        last_version: Some(recorded_version.to_owned()),
        focused: focused.min(saved.len().saturating_sub(1)),
        windows: saved,
        search_history: shared_state.search_history,
        recent_remotes: shared_state.recent_remotes,
        quick_terminal: quick,
    })
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn merge_keeps_disjoint_nested_fields_from_source_and_target() {
        let base = Config::default();
        let mut source = base.clone();
        source.terminal_font = Some("Menlo".to_owned());
        let mut target = base.clone();
        target.terminal_restore_output = Some(false);
        let merged = merge_config(&base, &source, &target).expect("valid merged config");
        assert_eq!(merged.terminal_font.as_deref(), Some("Menlo"));
        assert_eq!(merged.terminal_restore_output, Some(false));
    }

    #[test]
    fn merge_prefers_source_on_same_field_conflict() {
        let base = Config::default();
        let mut source = base.clone();
        source.terminal_font = Some("Menlo".to_owned());
        let mut target = base.clone();
        target.terminal_font = Some("Monaco".to_owned());
        let merged = merge_config(&base, &source, &target).expect("valid merged config");
        assert_eq!(merged.terminal_font.as_deref(), Some("Menlo"));
    }

    #[test]
    fn merge_keeps_disjoint_pref_fields_from_source_and_target() {
        let base = TincPrefs::default();
        let base_hc = HcConfig::default();
        let mut source = base.clone();
        source.window_opacity = 90;
        let mut target = base.clone();
        target.quick_terminal_width = 80;
        let (merged, _hc) = merge_prefs_and_hc(
            &base, &base_hc, &source, &base_hc, &target, &base_hc,
        )
        .expect("valid merged prefs");
        assert_eq!(merged.window_opacity, 90);
        assert_eq!(merged.quick_terminal_width, 80);
    }

    #[test]
    fn merge_prefers_source_pref_on_same_field_conflict() {
        let base = TincPrefs::default();
        let base_hc = HcConfig::default();
        let mut source = base.clone();
        source.window_opacity = 90;
        let mut target = base.clone();
        target.window_opacity = 60;
        let (merged, _hc) = merge_prefs_and_hc(
            &base, &base_hc, &source, &base_hc, &target, &base_hc,
        )
        .expect("valid merged prefs");
        assert_eq!(merged.window_opacity, 90);
    }

    #[test]
    fn merge_accepts_target_only_changes_when_source_is_unchanged() {
        let base = Config::default();
        let mut target = base.clone();
        target.terminal_font = Some("Monaco".to_owned());
        let merged = merge_config(&base, &base, &target).expect("valid merged config");
        assert_eq!(merged.terminal_font.as_deref(), Some("Monaco"));
    }
}
