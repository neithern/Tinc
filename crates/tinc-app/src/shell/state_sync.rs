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
            if slot.app.window_host.flags.is_settings_window {
                self.settings_view = Some(slot.app.settings.view_snapshot());
                continue;
            }
            // 仍有其他普通窗口打开时跳过正在关闭的窗口；若全部窗口都在退出，则完整采集它们（含下拉终端）。
            if has_open_normal && slot.app.window_host.flags.should_close {
                continue;
            }
            if slot.app.window_host.flags.is_quick_terminal {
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
            self.settings_view.clone(),
            &self.recorded_version,
            TincState::latest_loaded_or_saved,
        )
    }

    /// 采集并落盘当前全部窗口、标签页与窗格状态到 `state.json`。
    pub(super) fn persist_windows_state(&mut self, mode: crate::app::tabs::SnapshotMode) {
        if let Some(state) = self.collect_windows_state(mode) {
            state.save();
        }
    }

    /// 在关窗/退出前把各窗口尚未送达外壳的本地设置变更同步进权威快照并落盘。
    ///
    /// 先为所有窗口快照当前本地 delta（构造 `SettingsChange`），再逐个交给权威合并：合并后的
    /// 广播会把其他窗口的本地状态覆盖成当前权威值，若边读边合并就会丢掉后者尚未提交的改动。
    pub(super) fn flush_settings_authority(&mut self) {
        let keys: Vec<u32> = self.windows.iter().map(|slot| slot.key).collect();
        let mut pending = Vec::new();
        for key in keys {
            if let Some(change) = self
                .slot_mut(key)
                .and_then(|slot| slot.app.pending_settings_change())
            {
                pending.push(*change);
            }
        }
        for change in pending {
            self.sync_settings_change(change);
        }
        crate::app::settings::prefs::flush_canonical_save();
    }

    /// 外壳作为设置权威：合并窗口提交的基准→当前快照，递增版本并广播给所有窗口。
    ///
    /// 变更事件自带基准/当前快照，因此源窗口即使已经关闭也不会丢失待提交改动；
    /// 同理，乱序到达的旧事件由单调 `change_seq` 丢弃，不会把已提交的新字段回滚。
    pub(super) fn sync_settings_change(&mut self, change: crate::app::SettingsChange) {
        let from_key = change.window_key;
        let last_seq = self
            .settings_change_seq
            .get(&from_key)
            .copied()
            .unwrap_or(0);
        if !settings_change_is_current(last_seq, change.change_seq, change.base_rev, self.settings_rev) {
            return;
        }
        // 首次落盘的 Config 增量基线：优先用发起窗口记录的已读/已写配置快照，缺失时退回本次合并前
        // 的外壳权威配置；后续落盘由权威协调器以最近一次成功写入的内容作为基线。
        let base_config_hint = self
            .windows
            .iter()
            .find(|slot| slot.key == from_key)
            .map(|slot| (*slot.app.prefs_state.settings_sync.saved_config).clone())
            .unwrap_or_else(|| self.config.clone());
        let (merged_config, merged_prefs, merged_hc, merged_shared) = merge_settings_into(
            &self.config,
            &self.prefs,
            &self.hc_config,
            &self.shared_state,
            &change,
        );
        let mut prefs = merged_prefs;
        let merged_check_secs = self
            .prefs
            .last_update_check_secs
            .max(prefs.last_update_check_secs);
        prefs.last_update_check_secs = merged_check_secs;
        let hc_config = merged_hc;
        let sync_agents = change.agents_ready
            && self.installed_agents.as_ref() != Some(&change.installed_agents);
        if sync_agents {
            self.installed_agents = Some(change.installed_agents.clone());
        }
        let config_widened = merged_config != *change.config;
        let hotkey_changed = self.prefs.quick_terminal_hotkey != prefs.quick_terminal_hotkey;
        let shortcuts_changed = self.prefs.shortcuts != prefs.shortcuts || hotkey_changed;
        let old_quick_chord = self
            .shortcuts
            .chord(crate::app::shortcuts::ShortcutAction::ToggleQuickTerminal);
        let auto_update_enabled_now = !self.prefs.auto_check_updates && prefs.auto_check_updates;
        let language_changed = self.config.language != merged_config.language;
        let shared_changed = self.shared_state != merged_shared;
        self.config = merged_config.clone();
        self.prefs = prefs.clone();
        self.shared_state = merged_shared.clone();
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
        } else if change.hc_probed && (!self.hc_probed || self.hc_available != change.hc_available) {
            self.hc_available = change.hc_available;
            self.hc_probed = true;
        }
        let hc_avail_sync = self.hc_probed.then_some(self.hc_available);
        if auto_update_enabled_now {
            self.auto_update_not_before = std::time::Instant::now();
        }
        let new_rev = self.settings_rev.saturating_add(1);
        self.settings_rev = new_rev;
        self.settings_change_seq.insert(from_key, change.change_seq);
        // 外壳是唯一持久化权威：同一修订的 config+prefs+hc 作为一份快照投递到单写者线程，
        // 最新快照覆盖待写旧快照（按修订号合并），窗口本地整节写入已停用。
        if let Some(path) = crate::paths::config_path() {
            crate::app::settings::prefs::schedule_canonical_save(
                path,
                self.config.clone(),
                base_config_hint,
                self.prefs.clone(),
                self.hc_config.clone(),
                new_rev,
            );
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
        let fonts_already_applied = change.source_has_renderer && !config_widened;
        for slot in &mut self.windows {
            if language_changed
                && slot.app.window_host.flags.is_settings_window
                && let Some(window) = &slot.app.window_host.window
            {
                window.set_title(crate::i18n::tr("设置", "Settings"));
            }
            if slot.app.config.as_ref() != &merged_config {
                slot.app
                    .adopt_synced_config(merged_config.clone(), fonts_already_applied);
            }
            if slot.app.prefs_state.prefs != prefs {
                slot.app.adopt_prefs(prefs.clone());
            }
            if slot.app.transport_state.hc_runtime.config != hc_config
                || hc_avail_sync.is_some_and(|available| slot.app.transport_state.hc_runtime.available != available)
            {
                slot.app.adopt_hc_config(hc_config.clone(), hc_avail_sync);
            }
            if sync_agents {
                slot.app.adopt_installed_agents(change.installed_agents.clone());
            }
            if slot.app.tabs_state.search_state.shared_history.search_history != merged_shared.search_history {
                slot.app
                    .adopt_search_history(merged_shared.search_history.clone());
            }
            slot.app.tabs_state.search_state.shared_history.recent_remotes = merged_shared.recent_remotes.clone();
            slot.app.record_settings_synced(
                new_rev,
                &merged_config,
                &prefs,
                &hc_config,
                &merged_shared,
            );
            if shortcuts_changed {
                slot.app.adopt_shortcuts(Arc::clone(&self.shortcuts));
            }
            #[cfg(target_os = "macos")]
            let _ = self
                .proxy
                .send_event(TincEvent::RepositionTrafficLights(slot.key));
        }
        if shared_changed {
            self.save_all_windows();
        }
        #[cfg(target_os = "macos")]
        if let Some(status) = quick_hotkey_err {
            let target_app = self.target_window_mut();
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

}

/// 把一份设置变更事件（基准→当前快照）的各个组件独立合并到外壳权威设置；冲突字段采用源值。
///
/// 单个组件（`Config` / `TincPrefs` / `HcConfig`）合并或解析失败时，只把该组件回退为当前外壳权威值
/// 并记录告警，不覆盖其他组件的合并结果；共享历史与这些组件无关，始终执行三路 MRU 合并。
fn merge_settings_into(
    canonical_config: &Config,
    canonical_prefs: &TincPrefs,
    canonical_hc: &HcConfig,
    canonical_shared: &SharedUiState,
    change: &crate::app::SettingsChange,
) -> (Config, TincPrefs, HcConfig, SharedUiState) {
    let config = merge_config(&change.base_config, &change.config, canonical_config)
        .unwrap_or_else(|| {
            eprintln!("tinc: ignoring unmergeable config change; keeping canonical config");
            canonical_config.clone()
        });
    let prefs = merge_prefs(&change.base_prefs, &change.prefs, canonical_prefs).unwrap_or_else(|| {
        eprintln!("tinc: ignoring unmergeable preference change; keeping canonical preferences");
        canonical_prefs.clone()
    });
    let hc = merge_hc(&change.base_hc_config, &change.hc_config, canonical_hc).unwrap_or_else(|| {
        eprintln!("tinc: ignoring unmergeable hc change; keeping canonical hc config");
        canonical_hc.clone()
    });
    let shared = crate::app::state::merge_shared_ui_state(
        &change.base_shared_history,
        &change.shared_history,
        canonical_shared,
    );
    (config, prefs, hc, shared)
}

/// 只接受同一窗口新的变更序号，且基准版本不能来自未来；旧事件即使晚到也不会回滚新版本。
fn settings_change_is_current(last_seq: u64, change_seq: u64, base_rev: u64, settings_rev: u64) -> bool {
    change_seq > last_seq && base_rev <= settings_rev
}

/// 把 `target` 相对 `base` 的改动合并进 `current`：只有 target 改了而 current 没改的字段才接受 target；
/// 同一字段双方都改时保留 current（当前为源提交，冲突时源提交胜出），对象逐层合并以保留同节里的不同子项。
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

/// 以 `base` 为基线，把 source `current` 的偏好改动按字段合并进 `target`（不含 `hc` 子节）。
fn merge_prefs(base: &TincPrefs, current: &TincPrefs, target: &TincPrefs) -> Option<TincPrefs> {
    let base_json = Json::parse(&base.to_json_string_with_hc(&HcConfig::default()))?;
    let current_json = Json::parse(&current.to_json_string_with_hc(&HcConfig::default()))?;
    let target_json = Json::parse(&target.to_json_string_with_hc(&HcConfig::default()))?;
    let merged = merge_json_value(Some(&base_json), Some(&current_json), Some(&target_json))?;
    let text = format!("{{\"tinc\":{}}}", merged.compact());
    Some(TincPrefs::from_config_json_str_with_hc(&text).0)
}

/// 以 `base_hc` 为基线，把 source `current_hc` 的 `tinc.hc` 子节改动按字段合并进 `target_hc`。
fn merge_hc(base: &HcConfig, current: &HcConfig, target: &HcConfig) -> Option<HcConfig> {
    fn wrap(hc: &HcConfig) -> Option<Json> {
        Json::parse(&TincPrefs::default().to_json_string_with_hc(hc))
    }
    let base_json = wrap(base)?;
    let current_json = wrap(current)?;
    let target_json = wrap(target)?;
    let merged = merge_json_value(Some(&base_json), Some(&current_json), Some(&target_json))?;
    let text = format!("{{\"tinc\":{}}}", merged.compact());
    Some(TincPrefs::from_config_json_str_with_hc(&text).1)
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

/// 汇总待落盘的 `TincState`；当普通窗口列表为空且存在下拉终端快照时，保留权威状态中的
/// `windows` 与 `focused`，仅更新 `quick_terminal` 与 `shared_state`，避免清空普通窗口快照。
/// `load_existing` 必须返回内存中的权威快照（`TincState::latest_loaded_or_saved`），不要同步
/// 重读异步写队列尚未刷新的 `state.json`（旧文件会把已关闭窗口重新写回快照）。
pub(super) fn build_state_for_save(
    saved: Vec<SavedWindow>,
    focused: usize,
    quick: Option<SavedWindow>,
    shared_state: SharedUiState,
    settings_view: Option<winc_config::SettingsView>,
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
        if settings_view.is_some() {
            existing.settings_view = settings_view;
        }
        return Some(existing);
    }
    Some(TincState {
        last_version: Some(recorded_version.to_owned()),
        focused: focused.min(saved.len().saturating_sub(1)),
        windows: saved,
        search_history: shared_state.search_history,
        recent_remotes: shared_state.recent_remotes,
        settings_view,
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
        let mut source = base.clone();
        source.window_opacity = 90;
        let mut target = base.clone();
        target.quick_terminal_width = 80;
        let merged = merge_prefs(&base, &source, &target).expect("valid merged prefs");
        assert_eq!(merged.window_opacity, 90);
        assert_eq!(merged.quick_terminal_width, 80);
    }

    #[test]
    fn merge_prefers_source_pref_on_same_field_conflict() {
        let base = TincPrefs::default();
        let mut source = base.clone();
        source.window_opacity = 90;
        let mut target = base.clone();
        target.window_opacity = 60;
        let merged = merge_prefs(&base, &source, &target).expect("valid merged prefs");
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

    #[test]
    fn settings_change_gate_rejects_stale_and_future_revisions() {
        // 当前窗口的新序号：可接收。
        assert!(settings_change_is_current(0, 1, 0, 0));
        // 同窗口重复/旧序号：丢弃，避免晚到事件回滚已提交字段。
        assert!(!settings_change_is_current(1, 1, 0, 2));
        assert!(!settings_change_is_current(2, 1, 0, 3));
        // 基准版本来自未来：丢弃，绝不能回滚外壳权威快照。
        assert!(!settings_change_is_current(0, 1, 2, 1));
        // 基准稍旧但序号新：仍应按基准→当前快照合并（另一个窗口可能已改过其他字段）。
        assert!(settings_change_is_current(0, 3, 1, 2));
    }

    #[test]
    fn authoritative_merge_keeps_shell_change_when_source_only_edits_another_field() {
        let base = Config::default();
        let mut source = base.clone();
        source.terminal_font = Some("Menlo".to_owned());
        let mut canonical = base.clone();
        canonical.terminal_size = Some(17.0);
        let merged = merge_config(&base, &source, &canonical).expect("valid merged config");
        assert_eq!(merged.terminal_font.as_deref(), Some("Menlo"));
        assert_eq!(merged.terminal_size, Some(17.0));
    }

    #[test]
    fn settings_change_payload_is_self_contained_and_merges_after_source_window_closes() {
        let base = Config::default();
        let mut source = base.clone();
        source.terminal_font = Some("Menlo".to_owned());
        let mut canonical = base.clone();
        canonical.terminal_size = Some(17.0);

        let base_prefs = TincPrefs::default();
        let mut source_prefs = base_prefs.clone();
        source_prefs.window_opacity = 90;
        let mut canonical_prefs = base_prefs.clone();
        canonical_prefs.quick_terminal_width = 80;
        let base_hc = HcConfig::default();
        let base_shared = SharedUiState::default();
        let mut source_shared = base_shared.clone();
        source_shared.search_history = vec!["rust".to_owned()];
        let mut canonical_shared = base_shared.clone();
        canonical_shared.recent_remotes = vec!["prod".to_owned()];

        // 变更事件自带基准与当前快照；这里没有源窗口，仍能完成权威合并。
        let change = crate::app::SettingsChange {
            window_key: 7,
            change_seq: 1,
            base_rev: 0,
            config: Box::new(source.clone()),
            prefs: source_prefs.clone(),
            hc_config: base_hc.clone(),
            base_config: Box::new(base.clone()),
            base_prefs: base_prefs.clone(),
            base_hc_config: base_hc.clone(),
            shared_history: source_shared.clone(),
            base_shared_history: base_shared.clone(),
            hc_available: false,
            hc_probed: false,
            installed_agents: Vec::new(),
            agents_ready: false,
            source_has_renderer: false,
        };
        let (merged_config, merged_prefs, _merged_hc, merged_shared) =
            merge_settings_into(&canonical, &canonical_prefs, &base_hc, &canonical_shared, &change);
        assert_eq!(merged_config.terminal_font.as_deref(), Some("Menlo"));
        assert_eq!(merged_config.terminal_size, Some(17.0));
        assert_eq!(merged_prefs.window_opacity, 90);
        assert_eq!(merged_prefs.quick_terminal_width, 80);
        assert_eq!(merged_shared.search_history, vec!["rust".to_owned()]);
        assert_eq!(merged_shared.recent_remotes, vec!["prod".to_owned()]);
    }

    #[test]
    fn merge_hc_keeps_disjoint_fields_from_source_and_target() {
        use crate::app::hc::TerminalBackend;
        let base = HcConfig::default();
        let mut source = base.clone();
        source.backend = TerminalBackend::HerdrCore;
        let mut target = base.clone();
        target.hc_path = Some("/opt/bin/hc".to_owned());
        let merged = merge_hc(&base, &source, &target).expect("valid merged hc");
        assert_eq!(merged.backend, TerminalBackend::HerdrCore);
        assert_eq!(merged.hc_path.as_deref(), Some("/opt/bin/hc"));
    }

    #[test]
    fn config_merge_failure_falls_back_only_config_and_keeps_other_components() {
        use crate::app::hc::TerminalBackend;
        let base_config = Config::default();
        let mut canonical_config = base_config.clone();
        canonical_config.terminal_size = Some(17.0);
        let mut source_config = base_config.clone();
        // 超出 Config::EDITOR_SIZE_RANGE 的值会让合并后的 Config::parse 报告问题，从而触发
        // 该组件的解析失败回退；它不应影响 prefs/hc 与共享历史各自的合并结果。
        source_config.terminal_size = Some(999.0);

        let base_prefs = TincPrefs::default();
        let mut canonical_prefs = base_prefs.clone();
        canonical_prefs.quick_terminal_width = 80;
        let mut source_prefs = base_prefs.clone();
        source_prefs.window_opacity = 90;

        let base_hc = HcConfig::default();
        let mut canonical_hc = base_hc.clone();
        canonical_hc.hc_path = Some("/target/bin/hc".to_owned());
        let mut source_hc = base_hc.clone();
        source_hc.backend = TerminalBackend::HerdrCore;

        let base_shared = SharedUiState::default();
        let mut canonical_shared = base_shared.clone();
        canonical_shared.recent_remotes = vec!["prod".to_owned()];
        let mut source_shared = base_shared.clone();
        source_shared.search_history = vec!["rust".to_owned()];

        let change = crate::app::SettingsChange {
            window_key: 9,
            change_seq: 1,
            base_rev: 0,
            config: Box::new(source_config),
            prefs: source_prefs,
            hc_config: source_hc,
            base_config: Box::new(base_config),
            base_prefs: base_prefs.clone(),
            base_hc_config: base_hc.clone(),
            shared_history: source_shared,
            base_shared_history: base_shared,
            hc_available: false,
            hc_probed: false,
            installed_agents: Vec::new(),
            agents_ready: false,
            source_has_renderer: false,
        };

        assert!(merge_config(&change.base_config, &change.config, &canonical_config).is_none());
        let (config, prefs, hc, shared) = merge_settings_into(
            &canonical_config,
            &canonical_prefs,
            &canonical_hc,
            &canonical_shared,
            &change,
        );
        assert_eq!(config.terminal_size, Some(17.0), "bad config keeps canonical config");
        assert_eq!(prefs.window_opacity, 90);
        assert_eq!(prefs.quick_terminal_width, 80);
        assert_eq!(hc.backend, TerminalBackend::HerdrCore);
        assert_eq!(hc.hc_path.as_deref(), Some("/target/bin/hc"));
        assert_eq!(shared.search_history, vec!["rust".to_owned()]);
        assert_eq!(shared.recent_remotes, vec!["prod".to_owned()]);
    }
}
