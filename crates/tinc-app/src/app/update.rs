//! 检查更新与 macOS 应用内升级：通过 GitHub Releases `/releases/latest` 检测正式发布版本，
//! 支持应用内下载 DMG、SHA256 校验与 `.app` 原地原子替换升级。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use winc_config::Json;

use crate::i18n::tr;

use super::{NoticeLevel, NoticeTag, TincApp, ToastAction, ToastActionKind};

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

/// 构造指定版本 Release API URL（用于拉取更新日志）。
fn release_tag_api_url(version: &str) -> String {
    let clean = normalized_version(version);
    format!("https://api.github.com/repos/{GITHUB_REPO}/releases/tags/v{clean}")
}

/// 程序内查看更新日志时默认合并展示的最近正式版本数。
const RECENT_RELEASES_LIMIT: usize = 5;

/// 构造 GitHub Releases 列表 API URL（一次请求拉取最近多个正式版本日志）。
fn releases_list_api_url(limit: usize) -> String {
    format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page={limit}")
}

/// 构造指定版本 Release 页面 URL。
pub(crate) fn release_tag_url(version: &str) -> String {
    let clean = normalized_version(version);
    format!("https://github.com/{GITHUB_REPO}/releases/tag/v{clean}")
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
    /// 发现可用的新版本（含可选的已清理更新日志）。
    Available {
        latest: String,
        release_url: String,
        notes: Option<String>,
    },
    /// 正在下载并安装指定版本（含已下载字节数、可选总大小与校验安装阶段）。
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
        installing: bool,
    },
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

impl UpdateUiState {
    /// 返回下载/安装阶段的进度比例（`0.0..=1.0`）；非下载态或总大小未知时返回 `None`。
    pub(crate) fn download_progress_ratio(&self) -> Option<f32> {
        let Self::Downloading {
            downloaded,
            total,
            installing,
            ..
        } = self
        else {
            return None;
        };
        download_progress_ratio(*downloaded, *total, *installing)
    }
}

/// 后台检查更新的结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateCheckOutcome {
    /// 当前已是最新版本。
    UpToDate { current: String },
    /// 发现已正式发布的新版本，附带 Release 页面 URL 与可选更新日志。
    Available {
        latest: String,
        url: String,
        notes: Option<String>,
    },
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

/// 后台下载线程回传的事件：实时下载/安装进度或最终结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateDownloadEvent {
    Progress {
        version: String,
        downloaded: u64,
        total: Option<u64>,
        installing: bool,
    },
    Done(UpdateDownloadResult),
}

/// 后台下载任务回传给主线程的封装消息。
#[derive(Debug, Clone)]
pub(super) struct UpdateDownloadMessage {
    /// 是否抑制右上角 Toast（由设置窗口前台发起时仅更新设置内联状态）。
    suppress_toast: bool,
    event: UpdateDownloadEvent,
}

/// 格式化下载与安装阶段的状态文案（供「设置 → 关于」与主窗口 Toast 共用）。
pub(crate) fn format_download_status(
    version: &str,
    downloaded: u64,
    total: Option<u64>,
    installing: bool,
) -> String {
    if installing {
        return crate::i18n::tr_fmt!(
            "正在校验并安装 Tinc v{version}…",
            "Verifying & installing Tinc v{version}…"
        );
    }
    if let Some(total) = total.filter(|&t| t > 0) {
        let clamped = downloaded.min(total);
        let pct = ((clamped * 100) / total).min(100);
        let done_s = super::paste::format_size(clamped);
        let total_s = super::paste::format_size(total);
        return crate::i18n::tr_fmt!(
            "正在下载 v{version}… {pct}% ({done_s} / {total_s})",
            "Downloading v{version}… {pct}% ({done_s} / {total_s})"
        );
    }
    if downloaded > 0 {
        let done_s = super::paste::format_size(downloaded);
        return crate::i18n::tr_fmt!(
            "正在下载 v{version}… {done_s}",
            "Downloading v{version}… {done_s}"
        );
    }
    crate::i18n::tr_fmt!("正在下载 Tinc v{version}…", "Downloading Tinc v{version}…")
}

/// 计算下载进度比例（`0.0..=1.0`，`installing` 为 `true` 时返回 `1.0`）。
pub(crate) fn download_progress_ratio(
    downloaded: u64,
    total: Option<u64>,
    installing: bool,
) -> Option<f32> {
    if installing {
        return Some(1.0);
    }
    let total = total.filter(|&t| t > 0)?;
    Some((downloaded as f32 / total as f32).clamp(0.0, 1.0))
}

/// 后台按需拉取当前版本更新日志的回传结果。
#[derive(Debug, Clone)]
pub(super) struct ReleaseNotesResult {
    version: String,
    url: String,
    notes: Option<String>,
}

/// 本地持久化缓存的 Release 更新日志（供升级后离线秒开查看）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedReleaseNotes {
    version: String,
    notes: String,
    url: String,
    /// 是否已包含从 GitHub 合并拉取的最近多版本更新日志。
    recent: bool,
}

fn release_notes_cache_path() -> Option<PathBuf> {
    crate::paths::config_dir().map(|d| d.join("release-notes.json"))
}

fn load_cached_release_notes_from(path: &Path, expected_version: &str) -> Option<CachedReleaseNotes> {
    let text = std::fs::read_to_string(path).ok()?;
    let Json::Object(obj) = Json::parse(&text)? else {
        return None;
    };
    let version = obj.get("version").and_then(Json::as_str)?;
    if normalized_version(version) != normalized_version(expected_version) {
        return None;
    }
    let notes = obj.get("notes").and_then(Json::as_str)?.trim();
    if notes.is_empty() {
        return None;
    }
    let url = obj
        .get("url")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(|| release_tag_url(expected_version), str::to_owned);
    let recent = obj.get("recent").and_then(Json::as_bool).unwrap_or(false);
    Some(CachedReleaseNotes {
        version: normalized_version(version),
        notes: notes.to_owned(),
        url,
        recent,
    })
}

fn save_cached_release_notes(version: &str, notes: &str, url: &str, recent: bool) {
    let cleaned = notes.trim();
    if cleaned.is_empty() {
        return;
    }
    let Some(path) = release_notes_cache_path() else {
        return;
    };
    let mut obj = std::collections::BTreeMap::new();
    obj.insert("version".to_owned(), Json::String(normalized_version(version)));
    obj.insert("notes".to_owned(), Json::String(cleaned.to_owned()));
    obj.insert("url".to_owned(), Json::String(url.to_owned()));
    obj.insert("recent".to_owned(), Json::Bool(recent));
    let payload = Json::Object(obj).compact();
    crate::paths::enqueue_write_atomic(path, payload, false);
}

/// 清理 GitHub Release Markdown 正文：裁去固定安装说明与 Full Changelog，去掉粗体/行内代码标记并转为紧凑要点。
pub(crate) fn clean_release_notes(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("## install on macos") || lower.starts_with("### install on macos") {
            break;
        }
        if lower == "## what's changed" || lower.starts_with("**full changelog**:") {
            continue;
        }
        if trimmed.is_empty() {
            if lines.last().is_some_and(|l| !l.is_empty()) {
                lines.push(String::new());
            }
            continue;
        }
        let cleaned = if let Some(rest) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            strip_inline_markdown(rest.trim())
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            format!("• {}", strip_inline_markdown(rest.trim()))
        } else {
            strip_inline_markdown(trimmed)
        };
        if !cleaned.is_empty() {
            lines.push(cleaned);
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

fn strip_inline_markdown(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

impl TincApp {
    /// 同步更新状态到当前窗口及所有其他窗口（包含独立设置窗口）。
    fn emit_update_state(&mut self, state: UpdateUiState) {
        self.settings.update_state = state.clone();
        self.shell.notify_update_state(state);
        self.request_redraw();
    }

    /// 触发指定版本的安装更新（macOS 走应用内下载安装，其他平台打开 Release 页面）。
    pub(super) fn trigger_install_update(&self, version: String, release_url: String) {
        if cfg!(target_os = "macos") {
            self.shell.install_update(version, release_url);
        } else {
            super::links::open_url(&release_url);
        }
    }

    /// 统一上报更新下载/安装失败状态，并按需在右上角展示带发布页兜底按钮的错误提示。
    fn fail_update_download(&mut self, reason: String, release_url: String, suppress_toast: bool) {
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
            UpdateCheckOutcome::Available { latest, url, notes } => {
                self.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                self.shell.notify_config();
                self.emit_update_state(UpdateUiState::Available {
                    latest: latest.clone(),
                    release_url: url.clone(),
                    notes: notes.clone(),
                });
                if !suppress_toast {
                    let msg = crate::i18n::tr_fmt!("发现新版本 v{latest}", "New version v{latest}");
                    let action = ToastAction {
                        label: tr("查看更新", "View Update").to_owned(),
                        kind: ToastActionKind::ShowUpdateNotes {
                            version: latest,
                            release_url: url,
                            notes,
                        },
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
                self.shell.notify_config();
                self.emit_update_state(UpdateUiState::UpToDate {
                    current: current.clone(),
                });
                if manual && !suppress_toast {
                    let msg = crate::i18n::tr_fmt!(
                        "已是最新版本 v{current}",
                        "You're up to date (v{current})"
                    );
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

    /// 弹出「新版本更新内容」浮层，展示 Release 日志并提供「下载更新 / 取消」操作。
    pub(crate) fn show_update_notes_dialog(
        &mut self,
        version: String,
        release_url: String,
        notes: Option<String>,
    ) {
        let title = crate::i18n::tr_fmt!("Tinc v{version} 更新内容", "What's New in Tinc v{version}");
        let detail = notes
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let current = normalized_version(winc_version::VERSION);
                crate::i18n::tr_fmt!(
                    "当前版本 v{current}，可升级至 v{version}。点击下方按钮立即下载并安装。",
                    "Current version v{current}. Click below to download and install v{version}."
                )
            });
        let action_label = if cfg!(target_os = "macos") {
            tr("下载更新", "Download Update")
        } else {
            tr("前往发布页", "Open Release")
        }
        .to_owned();
        self.open_confirm_with_cancel(
            title,
            detail,
            action_label,
            Some(winc_i18n::t!("common-close")),
            false,
            super::ConfirmAction::InstallUpdate {
                version,
                release_url,
            },
        );
    }

    /// 弹出当前版本的「更新日志」浮层（附带前往 GitHub 发布页入口）。
    fn show_current_release_notes_dialog(&mut self, version: &str, notes: &str, url: String) {
        let title = crate::i18n::tr_fmt!("Tinc v{version} 更新日志", "Tinc v{version} Release Notes");
        self.open_confirm_with_cancel(
            title,
            notes.to_owned(),
            tr("前往发布页", "Open Release").to_owned(),
            Some(winc_i18n::t!("common-close")),
            false,
            super::ConfirmAction::OpenUrl(url),
        );
    }

    /// 打开更新日志：若有待安装的新版本优先展示新版更新内容，否则展示当前版本日志（优先读离线缓存，未命中时后台按需拉取）。
    pub(crate) fn open_release_notes(&mut self) {
        if let UpdateUiState::Available {
            latest,
            release_url,
            notes,
        } = self.settings.update_state.clone()
        {
            self.show_update_notes_dialog(latest, release_url, notes);
            return;
        }
        let current = normalized_version(winc_version::VERSION);
        let cached = release_notes_cache_path()
            .and_then(|p| load_cached_release_notes_from(&p, &current));
        if let Some(cached) = &cached
            && cached.recent
        {
            self.show_current_release_notes_dialog(&cached.version, &cached.notes, cached.url.clone());
            return;
        }
        if self.release_notes_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.release_notes_rx = Some(rx);
        if !self.is_settings_window && self.error_tag != NoticeTag::UpdateDownload {
            self.show_notice_level(
                NoticeLevel::Info,
                crate::i18n::tr_fmt!("正在获取 v{current} 更新日志…", "Loading v{current} release notes…"),
            );
            self.error_tag = NoticeTag::LoadingReleaseNotes;
        }
        let wake = self.wake.clone();
        let fallback_cached = cached;
        if std::thread::Builder::new()
            .name("tinc-release-notes".to_owned())
            .spawn(move || {
                let fetched = fetch_recent_release_notes(None, RECENT_RELEASES_LIMIT);
                let (url, notes) = match fetched {
                    Some((url, notes)) => {
                        save_cached_release_notes(&current, &notes, &url, true);
                        (url, Some(notes))
                    }
                    None => match fetch_release_notes_for_tag(&current) {
                        Some((url, notes)) => {
                            save_cached_release_notes(&current, &notes, &url, false);
                            (url, Some(notes))
                        }
                        None => match fallback_cached {
                            Some(c) => (c.url, Some(c.notes)),
                            None => (release_tag_url(&current), None),
                        },
                    },
                };
                let _ = tx.send(ReleaseNotesResult {
                    version: current,
                    url,
                    notes,
                });
                wake();
            })
            .is_err()
        {
            self.release_notes_rx = None;
            super::links::open_url(&release_tag_url(winc_version::VERSION));
        }
    }

    /// 轮询后台更新日志拉取结果；有状态变化时返回 `true`。
    pub(super) fn poll_release_notes(&mut self) -> bool {
        let Some(rx) = self.release_notes_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.release_notes_rx = None;
                if self.error_tag == NoticeTag::LoadingReleaseNotes {
                    self.dismiss_notice();
                }
                if let Some(notes) = result.notes {
                    self.show_current_release_notes_dialog(&result.version, &notes, result.url);
                } else {
                    super::links::open_url(&result.url);
                }
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.release_notes_rx = None;
                if self.error_tag == NoticeTag::LoadingReleaseNotes {
                    self.dismiss_notice();
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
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
        if let UpdateUiState::Available {
            latest,
            notes: Some(notes),
            ..
        } = &self.settings.update_state
            && normalized_version(latest) == normalized_version(&version)
        {
            save_cached_release_notes(&version, notes, &release_url, false);
        }
        let (tx, rx) = mpsc::channel();
        self.update_download_rx = Some(rx);
        self.emit_update_state(UpdateUiState::Downloading {
            version: version.clone(),
            downloaded: 0,
            total: None,
            installing: false,
        });
        if !suppress_toast {
            self.show_notice_level(
                NoticeLevel::Info,
                format_download_status(&version, 0, None, false),
            );
            self.error_tag = NoticeTag::UpdateDownload;
            self.error_until = Some(std::time::Instant::now() + Duration::from_secs(180));
        }
        let wake = self.wake.clone();
        let bg_release_url = release_url.clone();
        if std::thread::Builder::new()
            .name("tinc-update-download".to_owned())
            .spawn(move || {
                let on_progress = |downloaded: u64, total: Option<u64>, installing: bool| {
                    let _ = tx.send(UpdateDownloadMessage {
                        suppress_toast,
                        event: UpdateDownloadEvent::Progress {
                            version: version.clone(),
                            downloaded,
                            total,
                            installing,
                        },
                    });
                    wake();
                };
                let result = download_and_install_update(&version, &bg_release_url, &on_progress);
                let _ = tx.send(UpdateDownloadMessage {
                    suppress_toast,
                    event: UpdateDownloadEvent::Done(result),
                });
                wake();
            })
            .is_err()
        {
            self.update_download_rx = None;
            let reason =
                tr("启动更新下载线程失败", "Failed to start update download").to_owned();
            self.fail_update_download(reason, release_url, suppress_toast);
        }
    }

    /// 轮询后台下载进度与安装结果，同步状态并按需弹出重启或打开镜像提示。
    pub(super) fn poll_update_download(&mut self) -> bool {
        let mut changed = false;
        let mut final_msg: Option<(bool, UpdateDownloadResult)> = None;
        while let Some(rx) = self.update_download_rx.as_ref() {
            match rx.try_recv() {
                Ok(msg) => {
                    changed = true;
                    match msg.event {
                        UpdateDownloadEvent::Progress {
                            version,
                            downloaded,
                            total,
                            installing,
                        } => {
                            let status_text =
                                format_download_status(&version, downloaded, total, installing);
                            self.emit_update_state(UpdateUiState::Downloading {
                                version,
                                downloaded,
                                total,
                                installing,
                            });
                            if !msg.suppress_toast
                                && self.error.is_some()
                                && self.error_tag == NoticeTag::UpdateDownload
                            {
                                self.error = Some(status_text);
                                self.error_until =
                                    Some(std::time::Instant::now() + Duration::from_secs(180));
                            }
                        }
                        UpdateDownloadEvent::Done(result) => {
                            self.update_download_rx = None;
                            final_msg = Some((msg.suppress_toast, result));
                            break;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.update_download_rx = None;
                    changed = true;
                    final_msg = Some((
                        false,
                        UpdateDownloadResult::Failed {
                            reason: tr("更新下载线程意外中断", "Update download ended unexpectedly")
                                .to_owned(),
                            release_url: releases_latest_url(),
                        },
                    ));
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        let Some((suppress_toast, result)) = final_msg else {
            return changed;
        };
        match result {
            UpdateDownloadResult::InstalledAndReady { version, app_path } => {
                self.emit_update_state(UpdateUiState::ReadyToRelaunch {
                    version: version.clone(),
                    app_path: app_path.clone(),
                });
                if !suppress_toast {
                    let text = crate::i18n::tr_fmt!("已更新至 v{version}，重启即可生效", "Updated to v{version} — relaunch to finish");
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
                    let text = crate::i18n::tr_fmt!("已下载 v{version}（{file}），请在镜像窗口拖入应用程序", "Downloaded v{version} ({file}): drag Tinc.app to Applications");
                    self.show_notice_level(NoticeLevel::Success, text);
                }
            }
            UpdateDownloadResult::Failed {
                reason,
                release_url,
            } => self.fail_update_download(reason, release_url, suppress_toast),
        }
        true
    }

    /// 触发重启新版本应用包并退出当前实例。
    pub(super) fn relaunch_updated_app(&mut self, app_path: &Path) {
        self.flush_pending_config_saves();
        self.save_state();
        self.shell.relaunch(app_path.to_path_buf());
    }
}

/// 在后台线程中通过 GitHub Releases 获取最新发布版本并与当前版本比较。
fn check_for_updates_blocking() -> UpdateCheckOutcome {
    let current = normalized_version(winc_version::VERSION);
    let Some((remote_raw, url, fallback_notes)) = fetch_latest_release() else {
        return UpdateCheckOutcome::Failed;
    };
    let latest = normalized_version(&remote_raw);
    match is_newer(&latest, &current) {
        Some(true) => {
            let notes = fetch_recent_release_notes(Some(&current), RECENT_RELEASES_LIMIT)
                .map(|(_, body)| body)
                .or(fallback_notes)
                .or_else(|| fetch_release_notes_for_tag(&latest).map(|(_, body)| body));
            UpdateCheckOutcome::Available { latest, url, notes }
        }
        Some(false) => UpdateCheckOutcome::UpToDate { current },
        None => UpdateCheckOutcome::Failed,
    }
}

/// 请求 GitHub Releases API JSON 响应（供最新版本回退与按需拉取更新日志共用）。
fn fetch_github_release_api(api_url: &str) -> Option<String> {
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
            api_url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// 按版本号拉取对应 GitHub Release 的 `(html_url, cleaned_notes)`。
fn fetch_release_notes_for_tag(version: &str) -> Option<(String, String)> {
    let body = fetch_github_release_api(&release_tag_api_url(version))?;
    let (_, url, notes) = parse_github_release_json(&body)?;
    Some((url, notes?))
}

/// 一次请求拉取最近多个正式 GitHub Release 并合并更新日志（`newer_than` 非空时仅保留高于该版本的条目）。
/// 多拉取一部分条目，避免草稿/预发布或空正文版本挤占展示配额。
fn fetch_recent_release_notes(newer_than: Option<&str>, limit: usize) -> Option<(String, String)> {
    let per_page = (limit.saturating_mul(2)).clamp(limit, 20);
    let body = fetch_github_release_api(&releases_list_api_url(per_page))?;
    parse_github_releases_json(&body, newer_than, limit)
}

/// 从 GitHub Releases 列表 API JSON 数组中提取并合并最近 `limit` 个正式版本的更新日志。
fn parse_github_releases_json(
    body: &str,
    newer_than: Option<&str>,
    limit: usize,
) -> Option<(String, String)> {
    let Json::Array(items) = Json::parse(body)? else {
        return None;
    };
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut first_url: Option<String> = None;
    for item in items {
        let Some((version, url, Some(notes))) = parse_github_release_value(&item) else {
            continue;
        };
        if let Some(base) = newer_than
            && is_newer(&version, base) != Some(true)
        {
            continue;
        }
        if first_url.is_none() {
            first_url = Some(url);
        }
        sections.push((version, notes));
        if sections.len() >= limit {
            break;
        }
    }
    if sections.is_empty() {
        return None;
    }
    let merged = if sections.len() == 1 {
        sections.into_iter().next()?.1
    } else {
        sections
            .into_iter()
            .map(|(ver, notes)| format!("v{ver}\n{notes}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    Some((first_url.unwrap_or_else(releases_latest_url), merged))
}

/// 获取 GitHub 最新正式 Release 的 `(tag, release_url, optional_notes)`：
/// 1. 优先对 `/releases/latest` 发 HEAD 跟随重定向读取 `url_effective`（无 API 限频）；
/// 2. 重定向解析失败时回退到 `api.github.com/repos/.../releases/latest` JSON。
fn fetch_latest_release() -> Option<(String, String, Option<String>)> {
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
            return Some((tag, effective, None));
        }
    }

    let body = fetch_github_release_api(&releases_latest_api_url())?;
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

/// 从 GitHub Releases API JSON 响应中提取 `(version, html_url, cleaned_notes)`。
fn parse_github_release_json(body: &str) -> Option<(String, String, Option<String>)> {
    let val = Json::parse(body)?;
    parse_github_release_value(&val)
}

fn parse_github_release_value(val: &Json) -> Option<(String, String, Option<String>)> {
    let Json::Object(obj) = val else {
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
    let notes = obj
        .get("body")
        .and_then(Json::as_str)
        .map(clean_release_notes)
        .filter(|s| !s.is_empty());
    Some((version, url, notes))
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

/// 更新包 SHA256 校验失败的原因；任何错误结果都终止安装。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateChecksumError {
    /// 下载或读取 `SHA256SUMS` 失败。
    Unavailable,
    /// 清单里没有当前架构的 DMG 条目。
    MissingEntry,
    /// 摘要不匹配。
    Mismatch,
}

/// `SHA256SUMS` 必须存在、包含当前包条目且摘要匹配，否则 fail-closed。
fn validate_update_checksum(
    fetched: bool,
    sums_text: Option<&str>,
    filename: &str,
    digest_matches: impl FnOnce(&str) -> bool,
) -> Result<(), UpdateChecksumError> {
    if !fetched {
        return Err(UpdateChecksumError::Unavailable);
    }
    let Some(text) = sums_text else {
        return Err(UpdateChecksumError::Unavailable);
    };
    let Some(expected) = parse_sha256_entry(text, filename) else {
        return Err(UpdateChecksumError::MissingEntry);
    };
    if digest_matches(&expected) {
        Ok(())
    } else {
        Err(UpdateChecksumError::Mismatch)
    }
}

/// 预探测待下载文件的 `Content-Length`（跟随重定向后取最后一段响应头）。
fn fetch_content_length(url: &str) -> Option<u64> {
    let output = Command::new(http_client_bin())
        .args([
            "--fail",
            "--silent",
            "--head",
            "--location",
            "--connect-timeout",
            "3",
            "--max-time",
            "5",
            url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_content_length_header(&String::from_utf8_lossy(&output.stdout))
}

/// 从 `curl --head --location` 输出的多段响应头中提取最后一个 `Content-Length`。
fn parse_content_length_header(headers: &str) -> Option<u64> {
    let mut found = None;
    for line in headers.lines() {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(n) = val.trim().parse::<u64>()
            && n > 0
        {
            found = Some(n);
        }
    }
    found
}

fn download_and_install_update(
    version: &str,
    release_url: &str,
    on_progress: &impl Fn(u64, Option<u64>, bool),
) -> UpdateDownloadResult {
    use std::io::Read as _;
    use std::process::Stdio;

    let fail = |reason: String| UpdateDownloadResult::Failed {
        reason,
        release_url: release_url.to_owned(),
    };

    let clean_ver = normalized_version(version);
    let Some(dmg_name) = dmg_asset_name(&clean_ver, std::env::consts::ARCH) else {
        return fail(
            tr("当前系统架构暂不支持自动更新", "Automatic update is unsupported on this architecture")
                .to_owned(),
        );
    };

    #[cfg(unix)]
    let dir = match crate::paths::secure_private_temp_dir("tinc-update") {
        Some(dir) => dir,
        None => {
            return fail(
                tr("无法创建安全的更新临时目录", "Failed to create secure update directory")
                    .to_owned(),
            );
        }
    };
    #[cfg(not(unix))]
    let dir = std::env::temp_dir().join("tinc-update");

    let dmg_path = dir.join(&dmg_name);
    let sums_path = dir.join(format!("SHA256SUMS-{clean_ver}"));
    let _ = std::fs::remove_file(&dmg_path);
    let _ = std::fs::remove_file(&sums_path);

    let dmg_url = release_asset_url(&clean_ver, &dmg_name);
    let total = fetch_content_length(&dmg_url);
    on_progress(0, total, false);

    let mut child = match Command::new(http_client_bin())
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
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            let _ = std::fs::remove_file(&dmg_path);
            return fail(crate::i18n::tr_fmt!(
                "下载更新失败：{err}",
                "Failed to download update: {err}"
            ));
        }
    };

    let mut last_reported = 0u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                let downloaded = std::fs::metadata(&dmg_path).map_or(0, |m| m.len());
                if downloaded != last_reported {
                    last_reported = downloaded;
                    on_progress(downloaded, total, false);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => break Err(err),
        }
    };

    match status {
        Ok(st) if st.success() && dmg_path.is_file() => {
            let final_size = std::fs::metadata(&dmg_path).map_or(last_reported, |m| m.len());
            on_progress(final_size, total.or(Some(final_size)), true);
        }
        Ok(_) => {
            let mut err_buf = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err_buf);
            }
            let _ = std::fs::remove_file(&dmg_path);
            let detail = err_buf.trim().to_owned();
            return fail(crate::i18n::tr_fmt!(
                "下载更新失败：{detail}",
                "Failed to download update: {detail}"
            ));
        }
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&dmg_path);
            return fail(crate::i18n::tr_fmt!(
                "下载更新失败：{err}",
                "Failed to download update: {err}"
            ));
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
    let sums_text = if sums_fetched {
        std::fs::read_to_string(&sums_path).ok()
    } else {
        None
    };
    if let Err(reason) = validate_update_checksum(
        sums_fetched,
        sums_text.as_deref(),
        &dmg_name,
        |expected| verify_sha256(&dmg_path, expected),
    ) {
        let _ = std::fs::remove_file(&dmg_path);
        let _ = std::fs::remove_file(&sums_path);
        let message = match reason {
            UpdateChecksumError::Unavailable => tr(
                "无法获取更新包的 SHA256SUMS，已终止安装",
                "Could not fetch the update SHA256SUMS; installation aborted",
            ),
            UpdateChecksumError::MissingEntry => tr(
                "更新包 SHA256SUMS 缺少对应条目，已终止安装",
                "The update SHA256SUMS has no entry for this package; installation aborted",
            ),
            UpdateChecksumError::Mismatch => tr(
                "更新包 SHA256 校验失败，已终止安装",
                "Update package SHA256 verification failed",
            ),
        };
        return fail(message.to_owned());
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
pub(crate) fn is_newer(remote: &str, local: &str) -> Option<bool> {
    Some(parse_semver(remote)? > parse_semver(local)?)
}

#[cfg(test)]
mod tests {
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
}
