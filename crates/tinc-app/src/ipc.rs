//! 面向 AI Agent 与外部脚本的本地 Unix Socket 控制通道（复用 `tinc-ipc` `server` 实现）。

mod client;
mod server;

pub(crate) use client::decode_open_target_uri;
#[cfg(target_os = "linux")]
pub(crate) use client::try_forward_activate;
pub use server::{current_socket_path, start_server, sweep_stale_ipc_sockets};
pub(crate) use server::{has_watchers, publish_watch_event};

pub(crate) use tinc_ipc::{
    DEFAULT_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS, JsonWriter, json_is_ok,
};
pub use tinc_ipc::server::IpcGuard;
pub use tinc_ipc::{IpcRequest, SplitDirection, WaitCondition, WaitMode, json_error, json_string};
#[cfg(test)]
pub(crate) use tinc_ipc::parse_request;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn activate_request_and_open_target_uris_roundtrip() {
        let targets = vec![
            crate::app::OpenTarget::SshUrl("ssh://alice@example.com:2222".to_owned()),
            crate::app::OpenTarget::Path(PathBuf::from("/tmp/my project/测试.sh")),
        ];
        assert_eq!(
            tinc_ipc::encode_file_uri(Path::new("/tmp/my project/测试.sh")),
            "file:///tmp/my%20project/%E6%B5%8B%E8%AF%95.sh"
        );
        let payload = client::build_activate_request_json(&targets, Some("tok-123"));
        match parse_request(&payload).expect("valid activate request") {
            IpcRequest::Activate {
                uris,
                activation_token,
            } => {
                assert_eq!(activation_token.as_deref(), Some("tok-123"));
                let decoded: Vec<_> = uris
                    .iter()
                    .filter_map(|u| decode_open_target_uri(u))
                    .collect();
                assert_eq!(decoded, targets);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn json_string_escapes_controls_and_quotes() {
        assert_eq!(
            json_string("a\"b\\c\n\x08\x0c\x01"),
            "\"a\\\"b\\\\c\\n\\b\\f\\u0001\""
        );
    }

    #[test]
    fn json_is_ok_checks_top_level_bool_only() {
        assert!(json_is_ok(r#"{"ok":true,"pane":1}"#));
        assert!(!json_is_ok(r#"{"ok":false,"text":"\"ok\":true"}"#));
        assert!(!json_is_ok("not json"));
    }

    #[test]
    fn json_writer_handles_escaping_nesting_empty_and_options() {
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_str("esc", "a\"b\\c\n\r\t\x08\x0c\x01");
            w.field_opt_str("present", Some("hi"));
            w.field_opt_str("absent", None);
            w.field_opt_display("num_some", Some(42u16));
            w.field_opt_display("num_none", None::<u16>);
            w.field_opt_display_or_null("exit", None::<i32>);
            w.field_opt_display_or_null("dur", Some(120u64));
            w.field_array("empty_arr", |_| {});
            w.field_object("empty_obj", |_| {});
            w.field_array("nested", |w| {
                w.val_str("x");
                w.val_display(7);
                w.object(|w| {
                    w.field_str("k", "v");
                });
            });
        });
        let s = w.into_string();
        assert_eq!(
            s,
            r#"{"ok":true,"esc":"a\"b\\c\n\r\t\b\f\u0001","present":"hi","num_some":42,"exit":null,"dur":120,"empty_arr":[],"empty_obj":{},"nested":["x",7,{"k":"v"}]}"#
        );
        assert!(winc_config::Json::parse(&s).is_some());
    }
}
