//! 检查更新：后台拉取 GitHub 仓库 `VERSION` 并与当前版本对比。

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::i18n::{is_en, is_zh_hant, tr};

use super::{NoticeLevel, TincApp};

/// 每日自动检查更新的时间间隔（24 小时）。
pub(crate) const AUTO_UPDATE_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// 自动检查失败或进行中时的退避重试间隔（1 小时）。
pub(crate) const AUTO_UPDATE_RETRY_SECS: u64 = 60 * 60;

/// 返回当前 Unix 时间戳（秒）。
pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 判断距离上次成功检查更新是否已满 24 小时。
pub(crate) fn should_auto_check_now(last_check_secs: u64, now_secs: u64) -> bool {
    now_secs.saturating_sub(last_check_secs) >= AUTO_UPDATE_INTERVAL_SECS
}

/// GitHub 仓库路径（owner/repo）。
const GITHUB_REPO: &str = "neithern/Tinc";
/// 远端默认分支名。
const DEFAULT_BRANCH: &str = "main";

/// 构造项目 GitHub 仓库主页 URL。
pub(crate) fn repo_url() -> String {
    format!("https://github.com/{GITHUB_REPO}")
}

/// 构造远端 `VERSION` 文件 URL。
fn version_url() -> String {
    format!("https://raw.githubusercontent.com/{GITHUB_REPO}/{DEFAULT_BRANCH}/VERSION")
}

/// 构造指定版本的 GitHub Release 页面 URL。
fn release_tag_url(version: &str) -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/tag/v{version}")
}

/// 构造 GitHub Releases 最新页回退 URL。
fn releases_latest_url() -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/latest")
}

/// 后台检查更新的结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateCheckOutcome {
    /// 当前已是最新版本。
    UpToDate { current: String },
    /// 发现更新版本，附带目标 Release 页面 URL。
    Available {
        latest: String,
        url: String,
    },
    /// 网络请求或版本解析失败。
    Failed,
}

/// 后台检查更新回传给主线程的完整结果。
#[derive(Debug, Clone)]
pub(super) struct UpdateCheckResult {
    /// 是否由用户手动触发（自动检查仅在发现新版本时提示）。
    manual: bool,
    outcome: UpdateCheckOutcome,
}

impl TincApp {
    /// 启动后台检查更新任务（防重复并发）。
    pub(crate) fn start_update_check(&mut self, manual: bool) {
        if self.update_check_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.update_check_rx = Some(rx);
        let wake = self.wake.clone();
        if std::thread::Builder::new()
            .name("tinc-update-check".to_owned())
            .spawn(move || {
                let outcome = check_for_updates_blocking();
                let _ = tx.send(UpdateCheckResult { manual, outcome });
                wake();
            })
            .is_err()
        {
            self.update_check_rx = None;
            self.handle_update_outcome(manual, UpdateCheckOutcome::Failed);
        }
    }

    /// 轮询后台检查更新结果；有状态变化时返回 `true`。
    pub(super) fn poll_update_check(&mut self) -> bool {
        let Some(rx) = self.update_check_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.update_check_rx = None;
                self.handle_update_outcome(result.manual, result.outcome);
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_check_rx = None;
                self.handle_update_outcome(false, UpdateCheckOutcome::Failed);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    /// 处理检查更新结果：统一通过主窗口右上角 Toast 通知（自动检查仅在发现新版本时提示）。
    fn handle_update_outcome(&mut self, manual: bool, outcome: UpdateCheckOutcome) {
        match outcome {
            UpdateCheckOutcome::Available { latest, url } => {
                self.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                let msg = if is_en() {
                    format!("New version v{latest}")
                } else if is_zh_hant() {
                    format!("發現新版本 v{latest}")
                } else {
                    format!("发现新版本 v{latest}")
                };
                self.show_notice_with_action(
                    NoticeLevel::Success,
                    msg,
                    tr("前往更新", "Update").to_owned(),
                    url,
                    Duration::from_secs(15),
                );
            }
            UpdateCheckOutcome::UpToDate { current } => {
                self.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                if manual {
                    let msg = if is_en() {
                        format!("You're up to date (v{current})")
                    } else {
                        format!("已是最新版本 v{current}")
                    };
                    self.show_notice_level(NoticeLevel::Success, msg);
                }
            }
            UpdateCheckOutcome::Failed => {
                if manual {
                    let msg = tr(
                        "检查更新失败：无法连接 GitHub 获取最新版本",
                        "Update check failed: Could not reach GitHub",
                    )
                    .to_owned();
                    self.show_notice_level(NoticeLevel::Error, msg);
                }
            }
        }
    }
}

/// 在后台线程中拉取远端 `VERSION` 并与当前版本比较。
fn check_for_updates_blocking() -> UpdateCheckOutcome {
    let current = normalized_version(winc_version::VERSION);
    let Some(remote_raw) = fetch_remote_version() else {
        return UpdateCheckOutcome::Failed;
    };
    let latest = normalized_version(&remote_raw);
    match is_newer(&latest, &current) {
        Some(true) => {
            let url = resolve_release_url(&latest);
            UpdateCheckOutcome::Available { latest, url }
        }
        Some(false) => UpdateCheckOutcome::UpToDate { current },
        None => UpdateCheckOutcome::Failed,
    }
}

/// 通过系统 `curl` 拉取远端 `VERSION` 文本。
fn fetch_remote_version() -> Option<String> {
    let url = version_url();
    let output = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            "3",
            "--max-time",
            "6",
            &url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_owned())
    }
}

/// 探测对应版本 tag 的 Release 页面是否已发布，不可达时回退到 `/releases/latest`。
fn resolve_release_url(version: &str) -> String {
    let tag_url = release_tag_url(version);
    let ok = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--head",
            "--connect-timeout",
            "3",
            "--max-time",
            "5",
            &tag_url,
        ])
        .output()
        .is_ok_and(|out| out.status.success());
    if ok {
        tag_url
    } else {
        releases_latest_url()
    }
}

fn http_client_bin() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "/usr/bin/curl"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "curl"
    }
}

/// 去除首尾空白及可选的 `v`/`V` 前缀。
fn normalized_version(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_owned()
}

/// 将语义化版本号解析为 `(major, minor, patch)`，忽略 `-prerelease` / `+build` 后缀。
fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// 判断 `remote` 是否严格高于 `local`。
fn is_newer(remote: &str, local: &str) -> Option<bool> {
    Some(parse_semver(remote)? > parse_semver(local)?)
}

#[cfg(test)]
mod tests {
    use super::{
        AUTO_UPDATE_INTERVAL_SECS, is_newer, normalized_version, parse_semver,
        should_auto_check_now,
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
}
