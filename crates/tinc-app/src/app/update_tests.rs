//! `app/update.rs` 内联测试模块，按模块治理要求独立成文件。

use super::{
    AUTO_UPDATE_INTERVAL_SECS, UpdateChecksumError, dmg_asset_name, is_newer,
    normalized_version, parse_github_release_json, parse_release_tag_from_url, parse_semver,
    parse_sha256_entry, should_auto_check_now, validate_update_checksum,
};

#[test]
fn parses_standard_and_prefixed_semver() {
    assert_eq!(parse_semver("0.3.62"), Some((0, 3, 62)));
    assert_eq!(parse_semver("v1.2.3\n"), Some((1, 2, 3)));
    assert_eq!(parse_semver("V2.0.0-beta.1+exp"), Some((2, 0, 0)));
    assert_eq!(parse_semver("1.4"), Some((1, 4, 0)));
    assert_eq!(parse_semver(""), None);
    assert_eq!(parse_semver("0.3.62.1"), None);
    assert_eq!(parse_semver("not-a-version"), None);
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
