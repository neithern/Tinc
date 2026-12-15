//! 检查更新与 macOS 应用内升级：通过 GitHub Releases `/releases/latest` 检测正式发布版本，
//! 支持应用内下载 DMG、SHA256 校验与 `.app` 原地原子替换升级。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use winc_config::Json;

use crate::i18n::{is_en, is_zh_hant, tr};

use super::{NoticeLevel, TincApp, ToastAction, ToastActionKind};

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

/// 构造项目 GitHub 仓库主页 URL。
pub(crate) fn repo_url() -> String {
    format!("https://github.com/{GITHUB_REPO}")
}

/// 构造 GitHub Releases 最新页 URL（用于重定向探测与回退页面）。
fn releases_latest_url() -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/latest")
}

/// 构造 GitHub Releases 最新版 API URL（重定向探测失败时的回退源）。
fn releases_latest_api_url() -> String {
    format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest")
}

/// 构造指定版本 Release 附件的下载 URL。
fn release_asset_url(version: &str, filename: &str) -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/download/v{version}/{filename}")
}

/// 跨窗口共享的应用更新状态（驱动「设置 → 关于」内联状态与操作按钮）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum UpdateUiState {
    /// 尚未检查或已重置。
    #[default]
    Idle,
    /// 正在后台检查更新。
    Checking,
    /// 已是最新版本。
    UpToDate { current: String },
    /// 发现可用的新版本。
    Available { latest: String, release_url: String },
    /// 正在下载并安装指定版本。
    Downloading { version: String },
    /// 已替换 `.app` 并验签，等待点击重启生效。
    ReadyToRelaunch { version: String, app_path: PathBuf },
    /// 当前为开发构建或无可写 `.app`，已下载校验并打开 `.dmg`。
    OpenedDmg { version: String, dmg_path: PathBuf },
    /// 检查或下载失败（含原因与可选的发布页兜底链接）。
    Failed {
        reason: String,
        release_url: Option<String>,
    },
}

/// 后台检查更新的结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateCheckOutcome {
    /// 当前已是最新版本。
    UpToDate { current: String },
    /// 发现已正式发布的新版本，附带 Release 页面 URL。
    Available { latest: String, url: String },
    /// 网络请求或版本解析失败。
    Failed,
}

/// 后台检查更新回传给主线程的完整结果。
#[derive(Debug, Clone)]
pub(super) struct UpdateCheckResult {
    /// 是否由用户手动触发（自动检查仅在发现新版本时提示）。
    manual: bool,
    /// 是否抑制右上角 Toast（由设置窗口前台发起时仅更新设置内联状态）。
    suppress_toast: bool,
    outcome: UpdateCheckOutcome,
}

/// 后台下载与安装更新的完成结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateDownloadResult {
    /// 已静默替换 `.app` 包并验签，等待用户点击重启生效。
    InstalledAndReady { version: String, app_path: PathBuf },
    /// 已完成下载并校验（当前为开发构建或无可写 `.app` 包），已通过系统打开 `.dmg`。
    OpenedDmg { version: String, dmg_path: PathBuf },
    /// 下载、校验或安装失败（保留 Release 页面入口供手动下载）。
    Failed { reason: String, release_url: String },
}

/// 后台下载任务回传给主线程的封装消息。
#[derive(Debug, Clone)]
pub(super) struct UpdateDownloadMessage {
    /// 是否抑制右上角 Toast（由设置窗口前台发起时仅更新设置内联状态）。
    suppress_toast: bool,
    result: UpdateDownloadResult,
}

impl TincApp {
    /// 同步更新状态到当前窗口及所有其他窗口（包含独立设置窗口）。
    fn emit_update_state(&mut self, state: UpdateUiState) {
        self.settings.update_state = state.clone();
        (self.notify_update_state)(state);
        self.request_redraw();
    }

    /// 启动后台检查更新任务（防重复并发，默认展示右上角 Toast）。
    pub(crate) fn start_update_check(&mut self, manual: bool) {
        self.start_update_check_with(manual, false);
    }

    /// 启动后台检查更新任务，`suppress_toast` 为 true 时仅同步设置内联状态不弹 Toast。
    pub(crate) fn start_update_check_with(&mut self, manual: bool, suppress_toast: bool) {
        if self.update_check_rx.is_some() || self.update_download_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.update_check_rx = Some(rx);
        self.emit_update_state(UpdateUiState::Checking);
        let wake = self.wake.clone();
        if std::thread::Builder::new()
            .name("tinc-update-check".to_owned())
            .spawn(move || {
                let outcome = check_for_updates_blocking();
                let _ = tx.send(UpdateCheckResult {
                    manual,
                    suppress_toast,
                    outcome,
                });
                wake();
            })
            .is_err()
        {
            self.update_check_rx = None;
            self.handle_update_outcome(manual, suppress_toast, UpdateCheckOutcome::Failed);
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
                self.handle_update_outcome(result.manual, result.suppress_toast, result.outcome);
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_check_rx = None;
                self.handle_update_outcome(false, false, UpdateCheckOutcome::Failed);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    /// 处理检查更新结果：同步检查时间戳和全局更新状态，并按需展示右上角 Toast。
    fn handle_update_outcome(
        &mut self,
        manual: bool,
        suppress_toast: bool,
        outcome: UpdateCheckOutcome,
    ) {
        match outcome {
            UpdateCheckOutcome::Available { latest, url } => {
                self.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                (self.notify_config)();
                self.emit_update_state(UpdateUiState::Available {
                    latest: latest.clone(),
                    release_url: url.clone(),
                });
                if !suppress_toast {
                    let msg = if is_en() {
                        format!("New version v{latest}")
                    } else if is_zh_hant() {
                        format!("發現新版本 v{latest}")
                    } else {
                        format!("发现新版本 v{latest}")
                    };
                    let action = if cfg!(target_os = "macos") {
                        ToastAction {
                            label: tr("下载更新", "Download Update").to_owned(),
                            kind: ToastActionKind::InstallUpdate {
                                version: latest,
                                release_url: url,
                            },
                        }
                    } else {
                        ToastAction {
                            label: tr("前往更新", "Update").to_owned(),
                            kind: ToastActionKind::OpenUrl(url),
                        }
                    };
                    self.show_notice_with_action(
                        NoticeLevel::Success,
                        msg,
                        action,
                        Duration::from_secs(15),
                    );
                }
            }
            UpdateCheckOutcome::UpToDate { current } => {
                self.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                (self.notify_config)();
                self.emit_update_state(UpdateUiState::UpToDate {
                    current: current.clone(),
                });
                if manual && !suppress_toast {
                    let msg = if is_en() {
                        format!("You're up to date (v{current})")
                    } else {
                        format!("已是最新版本 v{current}")
                    };
                    self.show_notice_level(NoticeLevel::Success, msg);
                }
            }
            UpdateCheckOutcome::Failed => {
                let msg = tr(
                    "检查更新失败：无法连接 GitHub 获取最新版本",
                    "Update check failed: Could not reach GitHub",
                )
                .to_owned();
                if manual {
                    self.emit_update_state(UpdateUiState::Failed {
                        reason: msg.clone(),
                        release_url: None,
                    });
                    if !suppress_toast {
                        self.show_notice_level(NoticeLevel::Error, msg);
                    }
                } else {
                    self.emit_update_state(UpdateUiState::Idle);
                }
            }
        }
    }

    /// 在后台线程下载、校验并安装指定版本更新（默认展示右上角 Toast）。
    pub(super) fn start_update_download(&mut self, version: String, release_url: String) {
        self.start_update_download_with(version, release_url, false);
    }

    /// 在后台线程下载、校验并安装指定版本更新，`suppress_toast` 为 true 时仅同步设置内联状态。
    pub(crate) fn start_update_download_with(
        &mut self,
        version: String,
        release_url: String,
        suppress_toast: bool,
    ) {
        if self.update_download_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.update_download_rx = Some(rx);
        self.emit_update_state(UpdateUiState::Downloading {
            version: version.clone(),
        });
        if !suppress_toast {
            self.show_notice_level(
                NoticeLevel::Info,
                if is_en() {
                    format!("Downloading Tinc v{version}…")
                } else if is_zh_hant() {
                    format!("正在下載 Tinc v{version}…")
                } else {
                    format!("正在下载 Tinc v{version}…")
                },
            );
            self.error_until = Some(std::time::Instant::now() + Duration::from_secs(180));
        }
        let wake = self.wake.clone();
        let bg_release_url = release_url.clone();
        if std::thread::Builder::new()
            .name("tinc-update-download".to_owned())
            .spawn(move || {
                let result = download_and_install_update(&version, &bg_release_url);
                let _ = tx.send(UpdateDownloadMessage {
                    suppress_toast,
                    result,
                });
                wake();
            })
            .is_err()
        {
            self.update_download_rx = None;
            let reason =
                tr("启动更新下载线程失败", "Failed to start update download").to_owned();
            self.emit_update_state(UpdateUiState::Failed {
                reason: reason.clone(),
                release_url: Some(release_url.clone()),
            });
            if !suppress_toast {
                self.show_notice_with_action(
                    NoticeLevel::Error,
                    reason,
                    ToastAction {
                        label: tr("前往发布页", "Open Release").to_owned(),
                        kind: ToastActionKind::OpenUrl(release_url),
                    },
                    Duration::from_secs(15),
                );
            }
        }
    }

    /// 轮询后台下载与安装结果，同步状态并按需弹出重启或打开镜像提示。
    pub(super) fn poll_update_download(&mut self) -> bool {
        let Some(rx) = self.update_download_rx.as_ref() else {
            return false;
        };
        let msg = match rx.try_recv() {
            Ok(res) => {
                self.update_download_rx = None;
                res
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_download_rx = None;
                UpdateDownloadMessage {
                    suppress_toast: false,
                    result: UpdateDownloadResult::Failed {
                        reason: tr("更新下载线程意外中断", "Update download ended unexpectedly")
                            .to_owned(),
                        release_url: releases_latest_url(),
                    },
                }
            }
            Err(mpsc::TryRecvError::Empty) => return false,
        };
        let suppress_toast = msg.suppress_toast;
        match msg.result {
            UpdateDownloadResult::InstalledAndReady { version, app_path } => {
                self.emit_update_state(UpdateUiState::ReadyToRelaunch {
                    version: version.clone(),
                    app_path: app_path.clone(),
                });
                if !suppress_toast {
                    let text = if is_en() {
                        format!("Updated to v{version} — relaunch to finish")
                    } else if is_zh_hant() {
                        format!("已更新至 v{version}，重新啟動即可生效")
                    } else {
                        format!("已更新至 v{version}，重启即可生效")
                    };
                    self.show_notice_with_action(
                        NoticeLevel::Success,
                        text,
                        ToastAction {
                            label: tr("立即重启", "Relaunch").to_owned(),
                            kind: ToastActionKind::RelaunchApp(app_path),
                        },
                        Duration::from_secs(30),
                    );
                }
            }
            UpdateDownloadResult::OpenedDmg { version, dmg_path } => {
                let file = dmg_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Tinc.dmg")
                    .to_owned();
                self.emit_update_state(UpdateUiState::OpenedDmg {
                    version: version.clone(),
                    dmg_path,
                });
                if !suppress_toast {
                    let text = if is_en() {
                        format!("Downloaded v{version} ({file}): drag Tinc.app to Applications")
                    } else if is_zh_hant() {
                        format!("已下載 v{version}（{file}），請在映像檔視窗拖入應用程式")
                    } else {
                        format!("已下载 v{version}（{file}），请在镜像窗口拖入应用程序")
                    };
                    self.show_notice_level(NoticeLevel::Success, text);
                }
            }
            UpdateDownloadResult::Failed {
                reason,
                release_url,
            } => {
                self.emit_update_state(UpdateUiState::Failed {
                    reason: reason.clone(),
                    release_url: Some(release_url.clone()),
                });
                if !suppress_toast {
                    self.show_notice_with_action(
                        NoticeLevel::Error,
                        reason,
                        ToastAction {
                            label: tr("前往发布页", "Open Release").to_owned(),
                            kind: ToastActionKind::OpenUrl(release_url),
                        },
                        Duration::from_secs(15),
                    );
                }
            }
        }
        true
    }

    /// 触发重启新版本应用包并退出当前实例。
    pub(super) fn relaunch_updated_app(&mut self, app_path: &Path) {
        self.flush_pending_config_saves();
        self.save_state();
        (self.relaunch_cb)(app_path.to_path_buf());
    }
}

/// 在后台线程中通过 GitHub Releases 获取最新发布版本并与当前版本比较。
fn check_for_updates_blocking() -> UpdateCheckOutcome {
    let current = normalized_version(winc_version::VERSION);
    let Some((remote_raw, url)) = fetch_latest_release() else {
        return UpdateCheckOutcome::Failed;
    };
    let latest = normalized_version(&remote_raw);
    match is_newer(&latest, &current) {
        Some(true) => UpdateCheckOutcome::Available { latest, url },
        Some(false) => UpdateCheckOutcome::UpToDate { current },
        None => UpdateCheckOutcome::Failed,
    }
}

/// 获取 GitHub 最新正式 Release 的 `(tag, release_url)`：
/// 1. 优先对 `/releases/latest` 发 HEAD 跟随重定向读取 `url_effective`（无 API 限频）；
/// 2. 重定向解析失败时回退到 `api.github.com/repos/.../releases/latest` JSON。
fn fetch_latest_release() -> Option<(String, String)> {
    let latest_url = releases_latest_url();
    if let Ok(output) = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--head",
            "--location",
            "--output",
            "/dev/null",
            "--write-out",
            "%{url_effective}",
            "--connect-timeout",
            "3",
            "--max-time",
            "6",
            &latest_url,
        ])
        .output()
        && output.status.success()
    {
        let effective = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if let Some(tag) = parse_release_tag_from_url(&effective) {
            return Some((tag, effective));
        }
    }

    let api_url = releases_latest_api_url();
    let output = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--location",
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "User-Agent: Tinc",
            "--connect-timeout",
            "3",
            "--max-time",
            "6",
            &api_url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8(output.stdout).ok()?;
    parse_github_release_json(&body)
}

/// 从 GitHub `/releases/tag/<tag>` 重定向后的 URL 中提取版本号。
fn parse_release_tag_from_url(url: &str) -> Option<String> {
    let (_, after) = url.split_once("/releases/tag/")?;
    let tag = after.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() || parse_semver(tag).is_none() {
        return None;
    }
    Some(normalized_version(tag))
}

/// 从 GitHub Releases API JSON 响应中提取 `(version, html_url)`。
fn parse_github_release_json(body: &str) -> Option<(String, String)> {
    let Json::Object(obj) = Json::parse(body)? else {
        return None;
    };
    if obj.get("draft").and_then(Json::as_bool) == Some(true)
        || obj.get("prerelease").and_then(Json::as_bool) == Some(true)
    {
        return None;
    }
    let raw_tag = obj.get("tag_name").and_then(Json::as_str)?;
    parse_semver(raw_tag)?;
    let version = normalized_version(raw_tag);
    let url = obj
        .get("html_url")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(releases_latest_url, str::to_owned);
    Some((version, url))
}

/// 根据版本号与 CPU 架构生成与 GitHub Release 工作流一致的 DMG 文件名。
fn dmg_asset_name(version: &str, arch: &str) -> Option<String> {
    let suffix = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return None,
    };
    let clean = normalized_version(version);
    parse_semver(&clean)?;
    Some(format!("Tinc-{clean}-macos-{suffix}.dmg"))
}

/// 从 `SHA256SUMS` 文本中解析指定文件名对应的 64 位 SHA256 摘要。
fn parse_sha256_entry(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn download_and_install_update(version: &str, release_url: &str) -> UpdateDownloadResult {
    let clean_ver = normalized_version(version);
    let Some(dmg_name) = dmg_asset_name(&clean_ver, std::env::consts::ARCH) else {
        return UpdateDownloadResult::Failed {
            reason: tr("当前系统架构暂不支持自动更新", "Automatic update is unsupported on this architecture").to_owned(),
            release_url: release_url.to_owned(),
        };
    };

    #[cfg(unix)]
    let dir = match crate::paths::secure_private_temp_dir("tinc-update") {
        Some(dir) => dir,
        None => {
            return UpdateDownloadResult::Failed {
                reason: tr("无法创建安全的更新临时目录", "Failed to create secure update directory").to_owned(),
                release_url: release_url.to_owned(),
            };
        }
    };
    #[cfg(not(unix))]
    let dir = std::env::temp_dir().join("tinc-update");

    let dmg_path = dir.join(&dmg_name);
    let sums_path = dir.join(format!("SHA256SUMS-{clean_ver}"));
    let _ = std::fs::remove_file(&dmg_path);
    let _ = std::fs::remove_file(&sums_path);

    let dmg_url = release_asset_url(&clean_ver, &dmg_name);
    let dmg_ok = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            "5",
            "--max-time",
            "180",
            "--output",
        ])
        .arg(&dmg_path)
        .arg(&dmg_url)
        .output();
    match dmg_ok {
        Ok(out) if out.status.success() && dmg_path.is_file() => {}
        Ok(out) => {
            let _ = std::fs::remove_file(&dmg_path);
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return UpdateDownloadResult::Failed {
                reason: if is_en() {
                    format!("Failed to download update: {detail}")
                } else if is_zh_hant() {
                    format!("下載更新失敗：{detail}")
                } else {
                    format!("下载更新失败：{detail}")
                },
                release_url: release_url.to_owned(),
            };
        }
        Err(err) => {
            let _ = std::fs::remove_file(&dmg_path);
            return UpdateDownloadResult::Failed {
                reason: if is_en() {
                    format!("Failed to download update: {err}")
                } else if is_zh_hant() {
                    format!("下載更新失敗：{err}")
                } else {
                    format!("下载更新失败：{err}")
                },
                release_url: release_url.to_owned(),
            };
        }
    }

    let sums_url = release_asset_url(&clean_ver, "SHA256SUMS");
    let sums_fetched = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--location",
            "--connect-timeout",
            "3",
            "--max-time",
            "15",
            "--output",
        ])
        .arg(&sums_path)
        .arg(&sums_url)
        .output()
        .is_ok_and(|out| out.status.success());
    if sums_fetched
        && let Ok(sums_text) = std::fs::read_to_string(&sums_path)
        && let Some(expected) = parse_sha256_entry(&sums_text, &dmg_name)
        && !verify_sha256(&dmg_path, &expected)
    {
        let _ = std::fs::remove_file(&dmg_path);
        let _ = std::fs::remove_file(&sums_path);
        return UpdateDownloadResult::Failed {
            reason: tr("更新包 SHA256 校验失败，已终止安装", "Update package SHA256 verification failed").to_owned(),
            release_url: release_url.to_owned(),
        };
    }
    let _ = std::fs::remove_file(&sums_path);

    #[cfg(target_os = "macos")]
    if let Some(app_path) = running_writable_app_bundle()
        && install_app_from_dmg(&dmg_path, &app_path, &dir).is_ok()
    {
        let _ = std::fs::remove_file(&dmg_path);
        return UpdateDownloadResult::InstalledAndReady {
            version: clean_ver,
            app_path,
        };
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(&dmg_path).status();
    }
    UpdateDownloadResult::OpenedDmg {
        version: clean_ver,
        dmg_path,
    }
}

fn verify_sha256(path: &Path, expected_hex: &str) -> bool {
    let Ok(out) = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let actual = text.split_whitespace().next().unwrap_or("");
    actual.eq_ignore_ascii_case(expected_hex)
}

#[cfg(target_os = "macos")]
fn running_writable_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let canon = std::fs::canonicalize(&exe).unwrap_or(exe);
    if !canon.ends_with("Contents/MacOS/tinc") {
        return None;
    }
    let app_path = canon.parent()?.parent()?.parent()?.to_path_buf();
    if app_path.extension().and_then(|e| e.to_str()) != Some("app") {
        return None;
    }
    // 排除 App Translocation 只读随机挂载路径，以及需要提权的只读目录。
    let app_str = app_path.to_string_lossy();
    if app_str.contains("/AppTranslocation/") {
        return None;
    }
    let parent = app_path.parent()?;
    let probe = parent.join(format!(".tinc-update-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .ok()?;
    let _ = std::fs::remove_file(&probe);
    Some(app_path)
}

#[cfg(target_os = "macos")]
struct MountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for MountGuard {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(target_os = "macos")]
fn install_app_from_dmg(dmg_path: &Path, app_path: &Path, work_dir: &Path) -> Result<(), ()> {
    let mount_dir = work_dir.join(format!("mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mount_dir);
    std::fs::create_dir_all(&mount_dir).map_err(|_| ())?;

    let attach_ok = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .is_ok_and(|o| o.status.success());
    if !attach_ok {
        let _ = std::fs::remove_dir(&mount_dir);
        return Err(());
    }
    let _guard = MountGuard(mount_dir.clone());

    let src_app = mount_dir.join("Tinc.app");
    if !src_app.is_dir() {
        return Err(());
    }
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&src_app)
        .output()
        .is_ok_and(|o| o.status.success());
    if !verified {
        return Err(());
    }

    let parent = app_path.parent().ok_or(())?;
    let pid = std::process::id();
    let staged = parent.join(format!(".Tinc.app.new.{pid}"));
    let backup = parent.join(format!(".Tinc.app.old.{pid}"));
    let _ = std::fs::remove_dir_all(&staged);
    let _ = std::fs::remove_dir_all(&backup);

    let copied = Command::new("/usr/bin/ditto")
        .arg(&src_app)
        .arg(&staged)
        .output()
        .is_ok_and(|o| o.status.success());
    if !copied || !staged.is_dir() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(());
    }

    if std::fs::rename(app_path, &backup).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(());
    }
    if std::fs::rename(&staged, app_path).is_err() {
        let _ = std::fs::rename(&backup, app_path);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(());
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(())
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
        AUTO_UPDATE_INTERVAL_SECS, dmg_asset_name, is_newer, normalized_version,
        parse_github_release_json, parse_release_tag_from_url, parse_semver, parse_sha256_entry,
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
        let stable = r#"{"tag_name":"v0.3.90","html_url":"https://github.com/neithern/Tinc/releases/tag/v0.3.90","draft":false,"prerelease":false}"#;
        assert_eq!(
            parse_github_release_json(stable),
            Some((
                "0.3.90".to_owned(),
                "https://github.com/neithern/Tinc/releases/tag/v0.3.90".to_owned()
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
}
