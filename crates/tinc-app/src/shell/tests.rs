use super::state_sync::build_state_for_save;
use super::{
    config_uses_only_builtin_themes, should_probe_hc_on_startup, take_focused_pending_window,
};
use crate::app::TextMetrics;
use crate::app::hc::{HcConfig, TerminalBackend};
use crate::app::state::{SavedPane, SavedTab, SavedWindow, SharedUiState, TincState};
use crate::app::tabs::{DeferredPaneSpawn, DeferredTabSpawn, pop_deferred_tab_for_pane};
use crate::theme::{Themes, ViewFonts};

fn sample_window(cwd: &str) -> SavedWindow {
    SavedWindow {
        tabs: vec![SavedTab {
            name: String::new(),
            pinned: false,
            broadcast: false,
            zoomed: None,
            panes: vec![SavedPane {
                cwd: cwd.to_owned(),
                share: 1.0,
                hc: None,
                hc_attached: false,
                daemon_session: None,
                daemon_socket: None,
                output: None,
                locked: false,
                tag: None,
                shell: None,
                remote_target: None,
                ssh: None,
            }],
            pane_at: 0,
            layout: None,
        }],
        ..SavedWindow::default()
    }
}

#[test]
fn build_state_for_save_skips_when_both_normal_and_quick_are_empty() {
    let out = build_state_for_save(
        Vec::new(),
        0,
        None,
        SharedUiState {
            search_history: vec!["foo".to_owned()],
            recent_remotes: Vec::new(),
        },
        None,
        "0.4.0",
        || {
        panic!("should not load existing state when nothing to save")
    });
    assert!(out.is_none());
}

#[test]
fn build_state_for_save_preserves_existing_windows_when_only_quick_terminal_is_open() {
    let existing_normal = sample_window("/tmp/normal");
    let new_quick = sample_window("/tmp/quick");
    let existing_state = TincState {
        last_version: Some("0.0.1".to_owned()),
        focused: 0,
        windows: vec![existing_normal],
        search_history: vec!["old".to_owned()],
        recent_remotes: vec!["old-host".to_owned()],
        settings_view: None,
        quick_terminal: None,
    };
    let out = build_state_for_save(
        Vec::new(),
        0,
        Some(new_quick),
        SharedUiState {
            search_history: vec!["new".to_owned()],
            recent_remotes: vec!["new-host".to_owned()],
        },
        None,
        "0.4.0",
        move || existing_state,
    )
    .expect("should produce state when quick terminal snapshot exists");
    assert_eq!(out.last_version.as_deref(), Some("0.4.0"));
    assert_eq!(out.windows.len(), 1);
    assert_eq!(out.windows[0].tabs[0].panes[0].cwd, "/tmp/normal");
    assert_eq!(out.focused, 0);
    assert_eq!(
        out.quick_terminal
            .as_ref()
            .and_then(|w| w.tabs.first())
            .and_then(|t| t.panes.first())
            .map(|p| p.cwd.as_str()),
        Some("/tmp/quick")
    );
    assert_eq!(out.search_history, vec!["new".to_owned()]);
    assert_eq!(out.recent_remotes, vec!["new-host".to_owned()]);
}

#[test]
fn should_probe_hc_on_startup_skips_for_local_without_hc_panes() {
    let cfg = HcConfig {
        backend: TerminalBackend::Local,
        ..HcConfig::default()
    };
    let normal = vec![sample_window("/tmp/a")];
    let quick = sample_window("/tmp/q");
    assert!(!should_probe_hc_on_startup(&cfg, &normal, Some(&quick)));
}

#[test]
fn should_probe_hc_on_startup_triggers_for_herdr_core_backend() {
    let cfg = HcConfig {
        backend: TerminalBackend::HerdrCore,
        ..HcConfig::default()
    };
    assert!(should_probe_hc_on_startup(&cfg, &[], None));
}

#[test]
fn should_probe_hc_on_startup_triggers_when_any_saved_pane_has_hc() {
    let cfg = HcConfig {
        backend: TerminalBackend::Local,
        ..HcConfig::default()
    };
    let mut win = sample_window("/tmp/a");
    win.tabs[0].panes[0].hc = Some("127.0.0.1:9999".to_owned());
    assert!(should_probe_hc_on_startup(&cfg, &[win], None));

    let mut quick = sample_window("/tmp/q");
    quick.tabs[0].panes[0].hc = Some("127.0.0.1:9998".to_owned());
    assert!(should_probe_hc_on_startup(&cfg, &[], Some(&quick)));
}

#[test]
fn text_metrics_placeholder_has_positive_non_zero_cell() {
    let fonts = ViewFonts::of(&winc_config::Config::default());
    let metrics = TextMetrics::placeholder(&fonts);
    assert!(metrics.terminal_cell >= 1.0);
    assert!(metrics.terminal.ascent > 0.0);
    assert!(metrics.terminal.descent > 0.0);
    assert!(metrics.ui.cap_height > 0.0);
    assert!(metrics.ui.x_height > 0.0);
}

#[test]
fn config_uses_only_builtin_themes_matches_defaults_and_detects_custom() {
    let built_in = Themes::built_in();
    let mut cfg = winc_config::Config::default();
    assert!(config_uses_only_builtin_themes(&cfg, &built_in));

    cfg.dark_theme = Some("winc-night".to_owned());
    cfg.light_theme = Some("veil-snow".to_owned());
    assert!(config_uses_only_builtin_themes(&cfg, &built_in));

    cfg.dark_theme = Some("my-custom-dark-theme".to_owned());
    assert!(!config_uses_only_builtin_themes(&cfg, &built_in));
}

#[test]
fn take_focused_pending_window_prioritizes_focused_and_preserves_rest_for_save() {
    let mut pending = vec![
        sample_window("/tmp/w0"),
        sample_window("/tmp/w1"),
        sample_window("/tmp/w2"),
    ];
    let focused_win = take_focused_pending_window(&mut pending, 1).expect("focused window");
    assert_eq!(focused_win.tabs[0].panes[0].cwd, "/tmp/w1");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].tabs[0].panes[0].cwd, "/tmp/w0");
    assert_eq!(pending[1].tabs[0].panes[0].cwd, "/tmp/w2");

    // 模拟中途保存：已打开的焦点窗口 + 尚未错峰恢复的 pending_windows 合并保存，不丢失任何窗口。
    let mut merged = vec![focused_win];
    merged.extend(pending.iter().cloned());
    let saved = build_state_for_save(
        merged,
        0,
        None,
        SharedUiState::default(),
        None,
        "0.4.0",
        TincState::default,
    )
        .expect("saved state");
    assert_eq!(saved.windows.len(), 3);
    assert_eq!(saved.focused, 0);
    assert_eq!(saved.windows[0].tabs[0].panes[0].cwd, "/tmp/w1");
    assert_eq!(saved.windows[1].tabs[0].panes[0].cwd, "/tmp/w0");
    assert_eq!(saved.windows[2].tabs[0].panes[0].cwd, "/tmp/w2");
}

#[test]
fn pop_deferred_tab_for_pane_pops_matching_tab_on_demand_and_preserves_fifo_order() {
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(DeferredTabSpawn {
        pane_ids: vec![10, 11],
        panes: vec![DeferredPaneSpawn::Hc {
            pane_id: 10,
            generation: 1,
            addr: "127.0.0.1:1".to_owned(),
            cwd_str: "/tmp".to_owned(),
        }],
    });
    queue.push_back(DeferredTabSpawn {
        pane_ids: vec![20, 21],
        panes: vec![DeferredPaneSpawn::Hc {
            pane_id: 20,
            generation: 2,
            addr: "127.0.0.1:2".to_owned(),
            cwd_str: "/tmp".to_owned(),
        }],
    });
    queue.push_back(DeferredTabSpawn {
        pane_ids: vec![30],
        panes: vec![],
    });

    // 按需切换到窗格 21 所在标签：优先弹出第 2 项，且不影响剩余队列 FIFO 顺序。
    let popped = pop_deferred_tab_for_pane(&mut queue, 21).expect("matching deferred tab");
    assert_eq!(popped.pane_ids, vec![20, 21]);
    assert!(pop_deferred_tab_for_pane(&mut queue, 21).is_none());
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.pop_front().unwrap().pane_ids, vec![10, 11]);
    assert_eq!(queue.pop_front().unwrap().pane_ids, vec![30]);
}

#[test]
fn check_version_upgrade_triggers_only_on_strict_upgrade_and_never_downgrades_state() {
    use super::check_version_upgrade;

    assert_eq!(check_version_upgrade(None, "0.4.0"), (false, true));
    assert_eq!(check_version_upgrade(Some("0.3.161"), "0.4.0"), (true, true));
    assert_eq!(check_version_upgrade(Some("0.4.0"), "0.4.0"), (false, false));
    assert_eq!(check_version_upgrade(Some("0.4.0"), "0.3.161"), (false, false));
}

#[test]
fn collect_restored_daemon_sessions_includes_normal_and_quick_windows_and_respects_restore_flag() {
    use super::collect_restored_daemon_sessions;

    let mut w1 = sample_window("/tmp/w1");
    w1.tabs[0].panes[0].daemon_session = Some("s-100-1".to_owned());
    let mut hc_pane = w1.tabs[0].panes[0].clone();
    hc_pane.hc = Some("local/9".to_owned());
    hc_pane.daemon_session = Some("should-ignore-hc".to_owned());
    w1.tabs[0].panes.push(hc_pane);

    let mut quick = sample_window("/tmp/quick");
    quick.tabs[0].panes[0].daemon_session = Some("s-100-2".to_owned());

    let ids = collect_restored_daemon_sessions(true, &[w1.clone()], Some(&quick));
    assert_eq!(ids, vec!["s-100-1".to_owned(), "s-100-2".to_owned()]);

    assert!(
        collect_restored_daemon_sessions(false, &[w1], Some(&quick)).is_empty(),
        "disabling session restore must leave keep_sessions empty so orphans are reaped"
    );
}
