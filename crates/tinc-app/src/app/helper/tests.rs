//! `app/helper.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{PaneRoute, resolve_pane_route, should_keep_daemon_session};
use crate::app::settings::prefs::LocalKeepAlive;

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
