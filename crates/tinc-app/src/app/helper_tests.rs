//! `app/helper.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{PaneRoute, resolve_pane_route, should_keep_daemon_session};
use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};

#[test]
fn resolve_route_never_nests_hc_in_daemon() {
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::Local,
            LocalKeepAlive::All,
            true,
            Some("s1"),
            Some("/tmp/old.sock"),
        ),
        PaneRoute::Pipe
    );
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::HerdrCore,
            LocalKeepAlive::BusyOnly,
            true,
            None,
            None,
        ),
        PaneRoute::Pipe
    );
}

#[test]
fn resolve_route_selects_daemon_for_keep_alive_modes_and_saved_session() {
    assert_eq!(
        resolve_pane_route(TerminalBackend::Local, LocalKeepAlive::Off, false, None, None),
        PaneRoute::Pipe
    );
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::Local,
            LocalKeepAlive::BusyOnly,
            false,
            None,
            None,
        ),
        PaneRoute::Daemon { socket: None }
    );
    assert_eq!(
        resolve_pane_route(TerminalBackend::Local, LocalKeepAlive::All, false, None, None),
        PaneRoute::Daemon { socket: None }
    );
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::HerdrCore,
            LocalKeepAlive::All,
            false,
            None,
            None,
        ),
        PaneRoute::Pipe
    );
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::Local,
            LocalKeepAlive::Off,
            false,
            Some("sess-42"),
            Some("/tmp/tinc-pty/daemon-v1-100.sock"),
        ),
        PaneRoute::Daemon {
            socket: Some("/tmp/tinc-pty/daemon-v1-100.sock".to_owned()),
        }
    );
    assert_eq!(
        resolve_pane_route(
            TerminalBackend::Local,
            LocalKeepAlive::Off,
            false,
            Some("sess-42"),
            None,
        ),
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
fn hc_config_orthogonal_backend_and_keep_alive_json_compat() {
    assert_eq!(TerminalBackend::default(), TerminalBackend::Local);
    assert_eq!(LocalKeepAlive::default(), LocalKeepAlive::BusyOnly);

    let def = HcConfig::from_config_json_str("{}");
    assert_eq!(def.backend, TerminalBackend::Local);
    assert_eq!(def.local_keep_alive, LocalKeepAlive::BusyOnly);

    let explicit_off = HcConfig::from_config_json_str(
        r#"{"tinc":{"hc":{"localKeepAlive":"off"}}}"#,
    );
    assert_eq!(explicit_off.backend, TerminalBackend::Local);
    assert_eq!(explicit_off.local_keep_alive, LocalKeepAlive::Off);

    // 旧配置 `"backend": "local_persistent"` 自动迁移为 `Local` + `LocalKeepAlive::All`。
    let migrated = HcConfig::from_config_json_str(
        r#"{"tinc":{"hc":{"backend":"local_persistent"}}}"#,
    );
    assert_eq!(migrated.backend, TerminalBackend::Local);
    assert_eq!(migrated.local_keep_alive, LocalKeepAlive::All);

    // 若同级显式指定 `localKeepAlive`，以显式值为准。
    let override_ka = HcConfig::from_config_json_str(
        r#"{"tinc":{"hc":{"backend":"local_persistent","localKeepAlive":"off"}}}"#,
    );
    assert_eq!(override_ka.backend, TerminalBackend::Local);
    assert_eq!(override_ka.local_keep_alive, LocalKeepAlive::Off);

    let hc_with_ka = HcConfig::from_config_json_str(
        r#"{"tinc":{"hc":{"backend":"herdr_core","localKeepAlive":"all"}}}"#,
    );
    assert_eq!(hc_with_ka.backend, TerminalBackend::HerdrCore);
    assert_eq!(hc_with_ka.local_keep_alive, LocalKeepAlive::All);
}
