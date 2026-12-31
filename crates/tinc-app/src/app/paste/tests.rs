//! `app/paste.rs` 内联测试模块，按模块治理要求独立成文件。

use super::*;

#[test]
fn safe_name_replaces_shell_special_chars() {
    assert_eq!(
        safe_name("Screenshot 2026-12-11 at 10.png"),
        "Screenshot_2026-12-11_at_10.png"
    );
    assert_eq!(safe_name("a'b\"c$(d).txt"), "a_b_c__d_.txt");
    assert_eq!(safe_name("截图 1.png"), "截图_1.png");
}

#[test]
fn parse_ssh_command_preserves_connection_flags() {
    let s = parse_ssh_command_args(
        "ssh -p 2222 -i ~/.ssh/id_ed25519 -J bastion dev@prod.example.com tmux attach",
    )
    .expect("should parse ssh command");
    assert_eq!(s.display_host, "prod.example.com");
    assert_eq!(
        s.ssh_args,
        vec![
            "-p",
            "2222",
            "-i",
            "~/.ssh/id_ed25519",
            "-J",
            "bastion",
            "--",
            "dev@prod.example.com"
        ]
    );
}

#[test]
fn parse_ssh_command_extracts_control_path() {
    let s = parse_ssh_command_args("ssh -S /tmp/my.sock -4 mybox").unwrap();
    assert_eq!(s.display_host, "mybox");
    assert_eq!(s.control_path.as_deref(), Some("/tmp/my.sock"));
    assert_eq!(s.ssh_args, vec!["-4", "--", "mybox"]);
}

#[test]
fn shell_quote_path_escapes_spaces_and_single_quotes() {
    assert_eq!(crate::paths::shell_quote_path(Path::new("/tmp/a_b-1.txt")), "/tmp/a_b-1.txt");
    assert_eq!(crate::paths::shell_quote_path(Path::new("/tmp/my file's.txt")), "'/tmp/my file'\\''s.txt'");
}

#[test]
fn ssh_target_fingerprint_distinguishes_sessions_and_ps_fallback() {
    let s1 = SshTarget::Session(SshSession {
        ssh_args: vec!["-p".into(), "2222".into(), "--".into(), "dev@a".into()],
        display_host: "a".into(),
        control_path: None,
    });
    let s2 = SshTarget::Session(SshSession {
        ssh_args: vec!["-p".into(), "22".into(), "--".into(), "dev@b".into()],
        display_host: "b".into(),
        control_path: None,
    });
    let s1_same = SshTarget::Session(SshSession {
        ssh_args: vec!["-p".into(), "2222".into(), "--".into(), "dev@a".into()],
        display_host: "a".into(),
        control_path: Some("/tmp/s".into()),
    });
    assert_eq!(ssh_target_fingerprint(&s1), ssh_target_fingerprint(&s1_same));
    assert_ne!(ssh_target_fingerprint(&s1), ssh_target_fingerprint(&s2));
    assert_ne!(
        ssh_target_fingerprint(&s1),
        ssh_target_fingerprint(&SshTarget::DetectFromPs)
    );
}
