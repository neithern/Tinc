//! `app/helper.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{
    DaemonAttachOutcome, PaneActiveReason, PaneRoute, PaneSessionActivity,
    classify_attach_failure, classify_pane_session_activity, resolve_pane_route,
    should_keep_daemon_session,
};
use crate::app::settings::prefs::LocalKeepAlive;
use tinc_pty::client::DaemonAttachError;

#[test]
fn attach_failure_classification_keeps_disconnected_errors_retryable() {
    assert_eq!(
        classify_attach_failure(&DaemonAttachError::SessionNotFound),
        DaemonAttachOutcome::SessionGone
    );
    assert_eq!(
        classify_attach_failure(&DaemonAttachError::SessionClosing),
        DaemonAttachOutcome::SessionGone
    );
    for error in [
        DaemonAttachError::AlreadyAttached,
        DaemonAttachError::Transport("timed out waiting for pty-daemon control response".to_owned()),
        DaemonAttachError::Transport(
            "pty-daemon connection closed while waiting for control response".to_owned(),
        ),
        DaemonAttachError::Unexpected("unexpected attach response".to_owned()),
    ] {
        assert_eq!(
            classify_attach_failure(&error),
            DaemonAttachOutcome::Retryable,
            "{error}"
        );
    }
}

#[test]
fn resolve_route_selects_daemon_for_keep_alive_modes_and_saved_session() {
    assert_eq!(
        resolve_pane_route(LocalKeepAlive::Off, None, None),
        PaneRoute::Pipe
    );
    assert_eq!(
        resolve_pane_route(LocalKeepAlive::BusyOnly, None, None),
        PaneRoute::Daemon { socket: None }
    );
    assert_eq!(
        resolve_pane_route(LocalKeepAlive::All, None, None),
        PaneRoute::Daemon { socket: None }
    );
    assert_eq!(
        resolve_pane_route(
            LocalKeepAlive::Off,
            Some("sess-42"),
            Some("/tmp/tinc-pty/daemon-v1-100.sock"),
        ),
        PaneRoute::Daemon {
            socket: Some("/tmp/tinc-pty/daemon-v1-100.sock".to_owned()),
        }
    );
    assert_eq!(
        resolve_pane_route(LocalKeepAlive::Off, Some("sess-42"), None),
        PaneRoute::Daemon { socket: None }
    );
}

#[test]
fn should_keep_daemon_session_enforces_busy_only_all_and_off() {
    assert!(!should_keep_daemon_session(LocalKeepAlive::Off, true, false));
    assert!(!should_keep_daemon_session(LocalKeepAlive::Off, false, false));

    assert!(should_keep_daemon_session(LocalKeepAlive::BusyOnly, true, false));
    assert!(!should_keep_daemon_session(LocalKeepAlive::BusyOnly, false, false));
    assert!(!should_keep_daemon_session(LocalKeepAlive::BusyOnly, true, true));

    assert!(should_keep_daemon_session(LocalKeepAlive::All, true, false));
    assert!(should_keep_daemon_session(LocalKeepAlive::All, false, false));
    assert!(!should_keep_daemon_session(LocalKeepAlive::All, false, true));
}

#[test]
fn classify_session_activity_separates_active_from_idle() {
    // 本地空闲 Shell：不活跃，BusyOnly 不保活。
    let local_idle = classify_pane_session_activity(false, false, false, false);
    assert_eq!(local_idle, PaneSessionActivity::Inactive);
    assert!(!should_keep_daemon_session(
        LocalKeepAlive::BusyOnly,
        local_idle.is_active(),
        false
    ));

    // 未退出的空闲 Agent 会话：活跃，BusyOnly 保活。
    let agent_idle = classify_pane_session_activity(false, false, false, true);
    assert_eq!(
        agent_idle,
        PaneSessionActivity::Active(PaneActiveReason::AgentSession)
    );
    assert!(should_keep_daemon_session(
        LocalKeepAlive::BusyOnly,
        agent_idle.is_active(),
        false
    ));

    // 未退出的空闲远程/提权会话：活跃，BusyOnly 保活。
    let remote_idle = classify_pane_session_activity(false, false, true, false);
    assert_eq!(
        remote_idle,
        PaneSessionActivity::Active(PaneActiveReason::ExternalSession)
    );
    assert!(should_keep_daemon_session(
        LocalKeepAlive::BusyOnly,
        remote_idle.is_active(),
        false
    ));

    // 运行中任务优先级最高。
    assert_eq!(
        classify_pane_session_activity(false, true, true, true),
        PaneSessionActivity::Active(PaneActiveReason::RunningTask)
    );

    // 已退出后无论原会话类型均不活跃，也不保活。
    let exited_agent = classify_pane_session_activity(true, true, true, true);
    assert_eq!(exited_agent, PaneSessionActivity::Inactive);
    assert!(!should_keep_daemon_session(
        LocalKeepAlive::BusyOnly,
        exited_agent.is_active(),
        true
    ));
}

#[test]
fn local_env_sets_colorfgbg_for_dark_and_light_and_pty_theme_uses_terminal_colors() {
    let cfg = winc_config::Config::default();

    let dark_env = super::tail::local_env(&cfg, 1, 2, true);
    let dark_vals: Vec<&[u8]> = dark_env
        .iter()
        .filter(|(k, _)| k.as_slice() == b"COLORFGBG")
        .map(|(_, v)| v.as_slice())
        .collect();
    assert_eq!(dark_vals, vec![b"15;0".as_slice()]);

    let light_env = super::tail::local_env(&cfg, 1, 2, false);
    let light_vals: Vec<&[u8]> = light_env
        .iter()
        .filter(|(k, _)| k.as_slice() == b"COLORFGBG")
        .map(|(_, v)| v.as_slice())
        .collect();
    assert_eq!(light_vals, vec![b"0;15".as_slice()]);

    let mut palette = (*crate::theme::Themes::built_in().list(true)[0].palette).clone();
    palette.terminal_fg = cpui_render::Color::hex(0x112233);
    palette.terminal_bg = cpui_render::Color::hex(0xf4f5f6);
    palette.terminal_cursor = cpui_render::Color::hex(0x445566);
    let theme = super::pty_theme(&palette);
    assert_eq!(theme.fg, [0x11, 0x22, 0x33]);
    assert_eq!(theme.bg, [0xf4, 0xf5, 0xf6]);
    assert_eq!(theme.cursor, [0x44, 0x55, 0x66]);
    assert!(!theme.is_dark());
}
