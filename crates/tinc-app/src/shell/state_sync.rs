//! 跨窗口状态持久化与配置/快捷键/搜索历史同步。

use std::sync::Arc;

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
            if slot.app.is_settings_window {
                continue;
            }
            // 仍有其他普通窗口打开时跳过正在关闭的窗口；若全部窗口都在退出，则完整采集它们（含下拉终端）。
            if has_open_normal && slot.app.should_close {
                continue;
            }
            if slot.app.is_quick_terminal {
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
            mut prefs,
            hc_config,
            from_hc_available,
            from_hc_probed,
            from_agents,
            sync_agents,
            source_has_renderer,
        )) = self.slot(from_key).map(|s| {
            let agents = s.app.settings.installed_agents.clone();
            let sync_agents = s.app.agents_probed
                && s.app.agents_probe_started_at.is_none()
                && self.installed_agents.as_ref() != Some(&agents);
            (
                s.app.config.clone(),
                s.app.prefs.clone(),
                s.app.hc_config.clone(),
                s.app.hc_available,
                s.app.connect_probed || s.app.settings.hc_bin_path.is_some(),
                agents,
                sync_agents,
                s.app.renderer.is_some(),
            )
        }) else {
            return;
        };
        if sync_agents {
            self.installed_agents = Some(from_agents.clone());
        }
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
        let language_changed = self.config.language != config.language;
        self.config = (*config).clone();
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
            crate::i18n::apply_choice(config.language.as_ref());
            #[cfg(target_os = "macos")]
            {
                crate::macos::sync_apple_languages(
                    config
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
                && slot.app.is_settings_window
                && let Some(window) = &slot.app.window
            {
                window.set_title(crate::i18n::tr("设置", "Settings"));
            }
            if slot.key != from_key {
                slot.app
                    .adopt_synced_config((*config).clone(), source_has_renderer);
                slot.app.adopt_prefs(prefs.clone());
                slot.app.adopt_hc_config(hc_config.clone(), hc_avail_sync);
                if sync_agents {
                    slot.app.adopt_installed_agents(from_agents.clone());
                }
            } else if slot.app.prefs.last_update_check_secs < merged_check_secs {
                slot.app.prefs.last_update_check_secs = merged_check_secs;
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
            search_history: s.app.search_history.clone(),
            recent_remotes: s.app.recent_remotes.clone(),
        }) else {
            return;
        };
        self.shared_state = shared.clone();
        for slot in &mut self.windows {
            if slot.key != from_key {
                slot.app.adopt_search_history(shared.search_history.clone());
                slot.app.recent_remotes = shared.recent_remotes.clone();
            }
        }
        self.save_all_windows();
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
