//! `app/update.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{
    AUTO_UPDATE_INTERVAL_SECS, UpdateCheckOutcome, UpdateCheckSendGuard, UpdateChecksumError,
    dmg_asset_name, is_newer, normalized_version, parse_github_release_json,
    normalized_release_version, parse_release_tag_from_url, parse_semver, parse_sha256_entry,
    release_asset_url, release_tag_api_url, release_tag_url, should_auto_check_now,
    validate_update_checksum,
};

#[cfg(target_os = "macos")]
use super::{
    codesign_requirement, expected_team_identifier, parse_codesign_identity,
    validate_bundle_symlinks, verify_downloaded_app_identity,
};

#[cfg(target_os = "macos")]
const DEVELOPER_ID_IDENTITY: &str = "\
Executable=/Applications/Tinc.app/Contents/MacOS/tinc-gui
Identifier=com.deeix.tinc
Format=app bundle with Mach-O thin (arm64)
Authority=Developer ID Application: Example Corp (AB12CD34EF)
Authority=Developer ID Certification Authority
Authority=Apple Root CA
TeamIdentifier=AB12CD34EF
Sealed Resources version=2 rules=13 files=7
";

#[cfg(target_os = "macos")]
const APPLE_DEVELOPMENT_IDENTITY: &str = "\
Executable=/Applications/Tinc.app/Contents/MacOS/tinc-gui
Identifier=com.deeix.tinc
Format=app bundle with Mach-O thin (arm64)
Authority=Apple Development: Example (AB12CD34EF)
Authority=Apple Worldwide Developer Relations Certification Authority
Authority=Apple Root CA
TeamIdentifier=AB12CD34EF
";

#[cfg(target_os = "macos")]
const ADHOC_IDENTITY: &str = "\
Executable=/Applications/Tinc.app/Contents/MacOS/tinc-gui
Identifier=tinc
Format=Mach-O thin (arm64)
CodeDirectory v=20400 size=33544 flags=0x20002(adhoc,linker-signed) hashes=1045+0 location=embedded
Signature=adhoc
Info.plist=not bound
TeamIdentifier=not set
Sealed Resources=none
Internal requirements=none
";

#[test]
fn parses_standard_and_prefixed_semver() {
    assert_eq!(parse_semver("0.3.62"), Some((0, 3, 62)));
    assert_eq!(parse_semver("v1.2.3\n"), Some((1, 2, 3)));
    assert_eq!(parse_semver("V0.4.0"), Some((0, 4, 0)));
    // 发布版本必须严格为 major.minor.patch：后缀、两段版本、前导零与额外字符一律拒绝。
    assert_eq!(parse_semver("V2.0.0-beta.1+exp"), None);
    assert_eq!(parse_semver("0.4.0-rc.1"), None);
    assert_eq!(parse_semver("0.4.0+build"), None);
    assert_eq!(parse_semver("1.4"), None);
    assert_eq!(parse_semver("01.2.3"), None);
    assert_eq!(parse_semver("0.03.62"), None);
    assert_eq!(parse_semver("0.3.62/../../evil"), None);
    assert_eq!(parse_semver("0.3.62\n0.3.63"), None);
    assert_eq!(parse_semver(""), None);
    assert_eq!(parse_semver("0.3.62.1"), None);
    assert_eq!(parse_semver("not-a-version"), None);
    assert_eq!(normalized_release_version(" v0.3.62 "), Some("0.3.62".to_owned()));
    assert_eq!(normalized_release_version("v0.3.62-rc.1"), None);
}

#[test]
fn compares_versions_numerically() {
    assert_eq!(is_newer("0.3.63", "0.3.62"), Some(true));
    assert_eq!(is_newer("0.3.100", "0.3.62"), Some(true));
    assert_eq!(is_newer("0.4.0", "0.3.99"), Some(true));
    assert_eq!(is_newer("1.0.0", "0.99.99"), Some(true));
    assert_eq!(is_newer("0.3.62", "0.3.62"), Some(false));
    assert_eq!(is_newer("0.3.61", "0.3.62"), Some(false));
    assert_eq!(is_newer("invalid", "0.3.62"), None);
}

#[test]
fn normalizes_version_prefix() {
    assert_eq!(normalized_version("  v0.3.62\n"), "0.3.62");
    assert_eq!(normalized_version("0.3.62"), "0.3.62");
}

#[test]
fn daily_auto_check_respects_24h_interval() {
    let base = 1_700_000_000;
    assert!(should_auto_check_now(0, base));
    assert!(!should_auto_check_now(base, base + AUTO_UPDATE_INTERVAL_SECS - 1));
    assert!(should_auto_check_now(base, base + AUTO_UPDATE_INTERVAL_SECS));
    assert!(should_auto_check_now(base, base + AUTO_UPDATE_INTERVAL_SECS + 10));
    assert!(!should_auto_check_now(base + 100, base));
}

#[test]
fn parses_release_tag_from_redirect_url() {
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases/tag/v0.3.87"),
        Some("0.3.87".to_owned())
    );
    assert_eq!(
        parse_release_tag_from_url(
            "https://github.com/neithern/Tinc/releases/tag/0.4.0?ref=tinc"
        ),
        Some("0.4.0".to_owned())
    );
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases"),
        None
    );
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases/tag/latest"),
        None
    );
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases/tag/v0.4.0-rc.1"),
        None
    );
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases/tag/v0.4"),
        None
    );
    assert_eq!(
        parse_release_tag_from_url("https://github.com/neithern/Tinc/releases/tag/v0.4.0%2F.."),
        None
    );
}

#[test]
fn parses_github_release_json_skipping_prereleases() {
    let stable = r####"{"tag_name":"v0.3.90","html_url":"https://github.com/neithern/Tinc/releases/tag/v0.3.90","draft":false,"prerelease":false,"body":"## What's Changed\n\n### 修复\n- **SSH**：修复退出残留\n\n## Install on macOS 11 or later\nDownload dmg"}"####;
    assert_eq!(
        parse_github_release_json(stable),
        Some((
            "0.3.90".to_owned(),
            "https://github.com/neithern/Tinc/releases/tag/v0.3.90".to_owned(),
            Some("修复\n• SSH：修复退出残留".to_owned()),
        ))
    );
    let pre = r#"{"tag_name":"v0.4.0-rc.1","draft":false,"prerelease":true}"#;
    assert_eq!(parse_github_release_json(pre), None);

    // 即使 release 未标记 prerelease，带后缀或非严格版本的 tag 也必须拒绝。
    for bad in [
        r#"{"tag_name":"v0.4.0-rc.1","draft":false,"prerelease":false}"#,
        r#"{"tag_name":"v0.4.0+build","draft":false,"prerelease":false}"#,
        r#"{"tag_name":"v0.4","draft":false,"prerelease":false}"#,
        r#"{"tag_name":"v0.4.0/../../evil","draft":false,"prerelease":false}"#,
    ] {
        assert_eq!(parse_github_release_json(bad), None, "{bad}");
    }
}

#[test]
fn formats_dmg_asset_names_and_parses_sha256sums() {
    assert_eq!(
        dmg_asset_name("v0.3.86", "aarch64"),
        Some("Tinc-0.3.86-macos-arm64.dmg".to_owned())
    );
    assert_eq!(
        dmg_asset_name("0.3.86", "x86_64"),
        Some("Tinc-0.3.86-macos-x86_64.dmg".to_owned())
    );
    assert_eq!(dmg_asset_name("0.3.86", "riscv64"), None);
    assert_eq!(dmg_asset_name("0.3.86-rc.1", "aarch64"), None);
    assert_eq!(dmg_asset_name("../0.3.86", "aarch64"), None);
    assert_eq!(dmg_asset_name("0.3.86/../../evil", "aarch64"), None);

    let sums = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Tinc-0.3.86-macos-arm64.dmg\n\
                fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *Tinc-0.3.86-macos-x86_64.dmg\n";
    assert_eq!(
        parse_sha256_entry(sums, "Tinc-0.3.86-macos-arm64.dmg"),
        Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned())
    );
    assert_eq!(
        parse_sha256_entry(sums, "Tinc-0.3.86-macos-x86_64.dmg"),
        Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".to_owned())
    );
    assert_eq!(parse_sha256_entry(sums, "missing.dmg"), None);
}

#[test]
fn release_url_builders_reject_traversal_and_non_release_versions() {
    assert_eq!(
        release_tag_url("v0.3.86"),
        "https://github.com/neithern/Tinc/releases/tag/v0.3.86"
    );
    assert_eq!(
        release_tag_url("0.3.86-rc.1"),
        "https://github.com/neithern/Tinc/releases/latest"
    );
    assert_eq!(
        release_tag_url("../evil"),
        "https://github.com/neithern/Tinc/releases/latest"
    );
    assert_eq!(
        release_tag_api_url("0.3.86"),
        Some("https://api.github.com/repos/neithern/Tinc/releases/tags/v0.3.86".to_owned())
    );
    assert_eq!(release_tag_api_url("0.3.86-rc.1"), None);
    assert_eq!(release_tag_api_url("0.3.86/../../x"), None);

    assert_eq!(
        release_asset_url("v0.3.86", "Tinc-0.3.86-macos-arm64.dmg"),
        Some(
            "https://github.com/neithern/Tinc/releases/download/v0.3.86/Tinc-0.3.86-macos-arm64.dmg"
                .to_owned()
        )
    );
    assert_eq!(
        release_asset_url("0.3.86", "SHA256SUMS"),
        Some("https://github.com/neithern/Tinc/releases/download/v0.3.86/SHA256SUMS".to_owned())
    );
    for bad_version in [
        "0.3.86-rc.1",
        "0.3.86+build",
        "0.3.86/../../evil",
        "../0.3.86",
        "0.3",
        "0.3.86.1",
        "0.3.086",
        "0.3.86%2f..",
    ] {
        assert_eq!(
            release_asset_url(bad_version, "SHA256SUMS"),
            None,
            "{bad_version}"
        );
    }
    for bad_filename in [
        "",
        "..",
        "../evil",
        "dir/file",
        "dir\\file",
        ".hidden",
        "a b",
        "a?b",
        "a%2fb",
        "a..b",
    ] {
        assert_eq!(
            release_asset_url("0.3.86", bad_filename),
            None,
            "{bad_filename}"
        );
    }
}

#[test]
fn update_checksum_is_fail_closed_for_unavailable_missing_and_mismatch() {
    let name = "Tinc-0.3.86-macos-arm64.dmg";
    let good = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Tinc-0.3.86-macos-arm64.dmg\n";
    assert_eq!(
        validate_update_checksum(false, Some(good), name, |_| true),
        Err(UpdateChecksumError::Unavailable)
    );
    assert_eq!(
        validate_update_checksum(true, None, name, |_| true),
        Err(UpdateChecksumError::Unavailable)
    );
    assert_eq!(
        validate_update_checksum(true, Some(good), "other.dmg", |_| true),
        Err(UpdateChecksumError::MissingEntry)
    );
    assert_eq!(
        validate_update_checksum(true, Some(good), name, |_| false),
        Err(UpdateChecksumError::Mismatch)
    );
    assert_eq!(
        validate_update_checksum(true, Some(good), name, |expected| expected == "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        Ok(())
    );
}

#[test]
fn parses_content_length_and_progress_ratio() {
    let headers = "HTTP/2 302 \r\ncontent-length: 0\r\n\r\nHTTP/2 200 \r\nContent-Length: 5242880\r\n";
    assert_eq!(super::parse_content_length_header(headers), Some(5_242_880));
    assert_eq!(super::parse_content_length_header("HTTP/2 200\r\n"), None);
    assert_eq!(super::download_progress_ratio(250, Some(1000), false), Some(0.25));
    assert_eq!(super::download_progress_ratio(1200, Some(1000), false), Some(1.0));
    assert_eq!(super::download_progress_ratio(0, None, false), None);
    assert_eq!(super::download_progress_ratio(0, None, true), Some(1.0));
}

#[test]
fn merges_recent_github_releases_and_filters_newer_than() {
    let list = r####"[
        {"tag_name":"v0.4.8","html_url":"https://github.com/neithern/Tinc/releases/tag/v0.4.8","draft":false,"prerelease":false,"body":"- **进度条**：新增下载进度条"},
        {"tag_name":"v0.4.8-rc.1","draft":false,"prerelease":true,"body":"- rc"},
        {"tag_name":"v0.4.7","html_url":"https://github.com/neithern/Tinc/releases/tag/v0.4.7","draft":false,"prerelease":false,"body":"- 按需初始化\n\n## Install on macOS 11 or later\ndmg"},
        {"tag_name":"v0.4.2","html_url":"https://github.com/neithern/Tinc/releases/tag/v0.4.2","draft":false,"prerelease":false,"body":"- ACP TUI"}
    ]"####;
    let (url, merged) = super::parse_github_releases_json(list, Some("0.4.2"), 5).unwrap();
    assert_eq!(url, "https://github.com/neithern/Tinc/releases/tag/v0.4.8");
    assert_eq!(merged, "v0.4.8\n• 进度条：新增下载进度条\n\nv0.4.7\n• 按需初始化");

    let (_, all_two) = super::parse_github_releases_json(list, None, 2).unwrap();
    assert_eq!(all_two, "v0.4.8\n• 进度条：新增下载进度条\n\nv0.4.7\n• 按需初始化");
}

#[cfg(target_os = "macos")]
#[test]
fn parses_developer_id_apple_development_and_adhoc_identities() {
    let dev = parse_codesign_identity(DEVELOPER_ID_IDENTITY);
    assert_eq!(dev.identifier.as_deref(), Some("com.deeix.tinc"));
    assert_eq!(dev.team_identifier.as_deref(), Some("AB12CD34EF"));
    assert_eq!(dev.authorities.len(), 3);
    assert!(!dev.adhoc);
    assert!(dev.has_developer_id_authority());
    assert!(dev.has_apple_signature_authority());

    let apple_dev = parse_codesign_identity(APPLE_DEVELOPMENT_IDENTITY);
    assert_eq!(apple_dev.identifier.as_deref(), Some("com.deeix.tinc"));
    assert_eq!(apple_dev.team_identifier.as_deref(), Some("AB12CD34EF"));
    assert!(!apple_dev.adhoc);
    assert!(!apple_dev.has_developer_id_authority());
    assert!(apple_dev.has_apple_signature_authority());

    let adhoc = parse_codesign_identity(ADHOC_IDENTITY);
    assert_eq!(adhoc.identifier.as_deref(), Some("tinc"));
    assert_eq!(adhoc.team_identifier, None);
    assert!(adhoc.adhoc);
    assert!(adhoc.authorities.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn pins_expected_team_from_running_app_identity_and_fails_closed() {
    let dev = parse_codesign_identity(DEVELOPER_ID_IDENTITY);
    assert_eq!(expected_team_identifier(&dev), Ok("AB12CD34EF".to_owned()));

    // Apple Development 可明确当前 Team（本地开发签名）；下载包仍要求 Developer ID。
    let apple_dev = parse_codesign_identity(APPLE_DEVELOPMENT_IDENTITY);
    assert_eq!(
        expected_team_identifier(&apple_dev),
        Ok("AB12CD34EF".to_owned())
    );

    let adhoc = parse_codesign_identity(ADHOC_IDENTITY);
    assert!(expected_team_identifier(&adhoc).is_err());

    for output in [
        "Identifier=com.deeix.tinc\nTeamIdentifier=not set\nAuthority=Developer ID Application: Example (AB12CD34EF)\n",
        "Identifier=com.deeix.tinc\nTeamIdentifier=\nAuthority=Developer ID Application: Example (AB12CD34EF)\n",
        "Identifier=com.deeix.tinc\nAuthority=Developer ID Application: Example (AB12CD34EF)\n",
        "Identifier=com.example.tinc\nTeamIdentifier=AB12CD34EF\nAuthority=Developer ID Application: Example (AB12CD34EF)\n",
        "Identifier=com.deeix.tinc\nTeamIdentifier=AB12CD34EF\nAuthority=Self Signed: Tinc\n",
        "Identifier=com.deeix.tinc\nTeamIdentifier=AB12CD34EF\n",
    ] {
        let identity = parse_codesign_identity(output);
        assert!(expected_team_identifier(&identity).is_err(), "{output}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn builds_codesign_requirement_binding_bundle_id_and_team() {
    assert_eq!(
        codesign_requirement("AB12CD34EF"),
        Some(
            "anchor apple generic and identifier \"com.deeix.tinc\" and certificate leaf[subject.OU] = \"AB12CD34EF\""
                .to_owned()
        )
    );
    assert!(codesign_requirement("").is_none());
    assert!(codesign_requirement("AB12\" or true or \"").is_none());
    assert!(codesign_requirement("AB12 CD34EF").is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn verifies_downloaded_identity_and_rejects_untrusted_signatures() {
    let dev = parse_codesign_identity(DEVELOPER_ID_IDENTITY);
    assert!(verify_downloaded_app_identity(&dev, "AB12CD34EF").is_ok());
    // Team 不一致。
    assert!(verify_downloaded_app_identity(&dev, "ZZZZZZZZZZ").is_err());
    // 非合法 Team 字符串。
    assert!(verify_downloaded_app_identity(&dev, "AB12 CD34EF").is_err());

    // 同一 Team 但只是 Apple Development（非 Developer ID）不允许自动安装。
    let apple_dev = parse_codesign_identity(APPLE_DEVELOPMENT_IDENTITY);
    assert!(verify_downloaded_app_identity(&apple_dev, "AB12CD34EF").is_err());

    // ad-hoc 与缺失 Team/Authority。
    let adhoc = parse_codesign_identity(ADHOC_IDENTITY);
    assert!(verify_downloaded_app_identity(&adhoc, "AB12CD34EF").is_err());
    let no_authority = parse_codesign_identity(
        "Identifier=com.deeix.tinc\nTeamIdentifier=AB12CD34EF\n",
    );
    assert!(verify_downloaded_app_identity(&no_authority, "AB12CD34EF").is_err());

    // 标识不匹配。
    let wrong_id = parse_codesign_identity(
        "Identifier=com.example.tinc\nTeamIdentifier=AB12CD34EF\nAuthority=Developer ID Application: Example (AB12CD34EF)\n",
    );
    assert!(verify_downloaded_app_identity(&wrong_id, "AB12CD34EF").is_err());
}

#[test]
fn panicking_update_check_worker_delivers_failure_with_flags_and_wake() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (tx, rx) = std::sync::mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        wake_count.fetch_add(1, Ordering::SeqCst);
    });

    let handle = std::thread::spawn(move || {
        let _guard = UpdateCheckSendGuard::new(tx, wake, true, true);
        panic!("simulated update-check worker panic");
    });
    assert!(handle.join().is_err());

    let result = rx.recv().expect("guard must send a failure result");
    assert!(result.manual);
    assert!(result.suppress_toast);
    assert!(matches!(result.outcome, UpdateCheckOutcome::Failed));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn update_check_guard_sends_normal_result_once_without_fallback() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (tx, rx) = std::sync::mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        wake_count.fetch_add(1, Ordering::SeqCst);
    });
    let mut guard = UpdateCheckSendGuard::new(tx, wake, false, false);
    guard.send_result(UpdateCheckOutcome::UpToDate {
        current: "0.4.16".to_owned(),
    });
    drop(guard);

    let result = rx.recv().expect("normal result");
    assert!(!result.manual);
    assert!(!result.suppress_toast);
    assert!(matches!(
        result.outcome,
        UpdateCheckOutcome::UpToDate { ref current } if current == "0.4.16"
    ));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn bundle_symlink_boundary_rejects_escape_dangling_and_root_links() {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let root = std::env::temp_dir().join(format!(
        "tinc-update-bundle-scope-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mount = root.join("mount");
    let app = mount.join("Tinc.app");
    let resources = app.join("Contents/Resources");
    let macos = app.join("Contents/MacOS");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::write(macos.join("tinc"), b"binary").unwrap();
    std::fs::write(resources.join("NOTICE"), b"notice").unwrap();
    std::fs::write(mount.join("outside.txt"), b"host data").unwrap();

    // 指向 bundle 内部的相对链接合法。
    let internal = resources.join("current-tinc");
    symlink("../MacOS/tinc", &internal).unwrap();
    assert!(validate_bundle_symlinks(&app, &mount).is_ok());
    std::fs::remove_file(&internal).unwrap();

    // 逃逸到 bundle 之外（虽仍在挂载卷内）的链接必须拒绝。
    let escape = resources.join("escape");
    symlink("../../../outside.txt", &escape).unwrap();
    assert!(validate_bundle_symlinks(&app, &mount).is_err());
    std::fs::remove_file(&escape).unwrap();

    // 悬空链接无法解析，同样拒绝（避免后续工具跟随未解析链接）。
    let dangling = resources.join("dangling");
    symlink("missing-target", &dangling).unwrap();
    assert!(validate_bundle_symlinks(&app, &mount).is_err());
    std::fs::remove_file(&dangling).unwrap();

    // Tinc.app 本身是符号链接时拒绝。
    let app_link = mount.join("TincLink.app");
    symlink("Tinc.app", &app_link).unwrap();
    assert!(validate_bundle_symlinks(&app_link, &mount).is_err());
    std::fs::remove_file(&app_link).unwrap();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn latest_ready_release_skips_unbuilt_platform_assets_and_bounds_notes() {
    let list = r#"[
        {
            "tag_name": "v0.4.56",
            "html_url": "https://github.com/neithern/Tinc/releases/tag/v0.4.56",
            "body": "- Linux support still building",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "Tinc-0.4.56-macos-arm64.dmg"},
                {"name": "SHA256SUMS"}
            ]
        },
        {
            "tag_name": "v0.4.50",
            "html_url": "https://github.com/neithern/Tinc/releases/tag/v0.4.50",
            "body": "- Ready RPM release",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "Tinc-0.4.50-linux-aarch64.rpm"},
                {"name": "SHA256SUMS-linux"}
            ]
        },
        {
            "tag_name": "v0.4.41",
            "html_url": "https://github.com/neithern/Tinc/releases/tag/v0.4.41",
            "body": "- Older release",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "Tinc-0.4.41-linux-aarch64.rpm"},
                {"name": "SHA256SUMS-linux"}
            ]
        }
    ]"#;
    let resolve = |ver: &str| {
        Some((
            format!("Tinc-{ver}-linux-aarch64.rpm"),
            "SHA256SUMS-linux",
        ))
    };

    // v0.4.56 尚无 Linux RPM，应跳过并命中 v0.4.50，且更新日志不包含未就绪的 v0.4.56。
    let (ver, url, notes) =
        super::parse_latest_ready_release_from_json(list, "0.4.41", resolve).unwrap();
    assert_eq!(ver, "0.4.50");
    assert!(url.ends_with("/v0.4.50"));
    let notes = notes.unwrap();
    assert!(notes.contains("Ready RPM release"));
    assert!(!notes.contains("still building"));

    // 若当前已是 0.4.50 且 0.4.56 缺少 Linux RPM，应返回 None（按已是最新处理）。
    assert!(super::parse_latest_ready_release_from_json(list, "0.4.50", resolve).is_none());
}

#[test]
fn latest_ready_release_requires_both_package_and_checksum_asset() {
    let missing_sums = r#"[
        {
            "tag_name": "v0.4.56",
            "html_url": "https://github.com/neithern/Tinc/releases/tag/v0.4.56",
            "body": "- Partial upload",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "Tinc-0.4.56-linux-aarch64.rpm"}
            ]
        }
    ]"#;
    let resolve = |ver: &str| {
        Some((
            format!("Tinc-{ver}-linux-aarch64.rpm"),
            "SHA256SUMS-linux",
        ))
    };
    assert!(super::parse_latest_ready_release_from_json(missing_sums, "0.4.41", resolve).is_none());
}
