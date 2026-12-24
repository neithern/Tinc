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

/// 构造指定版本 Release API URL（用于拉取更新日志）；版本号必须是严格的
/// `major.minor.patch` 发布版本，否则返回 `None`。
fn release_tag_api_url(version: &str) -> Option<String> {
    let clean = normalized_release_version(version)?;
    Some(format!(
        "https://api.github.com/repos/{GITHUB_REPO}/releases/tags/v{clean}"
    ))
}

/// 程序内查看更新日志时默认合并展示的最近正式版本数。
const RECENT_RELEASES_LIMIT: usize = 5;

/// 构造 GitHub Releases 列表 API URL（一次请求拉取最近多个正式版本日志）。
fn releases_list_api_url(limit: usize) -> String {
    format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page={limit}")
}

/// 构造指定版本 Release 页面 URL。
pub(crate) fn release_tag_url(version: &str) -> String {
    match normalized_release_version(version) {
        Some(clean) => format!("https://github.com/{GITHUB_REPO}/releases/tag/v{clean}"),
        None => releases_latest_url(),
    }
}

/// 附件文件名白名单：只允许单段、非隐藏的 ASCII 文件名字符，禁止 `..`/路径分隔符。
fn safe_asset_filename(filename: &str) -> bool {
    !filename.is_empty()
        && filename.len() <= 128
        && !filename.starts_with('.')
        && !filename.contains("..")
        && filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// 构造指定版本 Release 附件的下载 URL；版本号或文件名非法时返回 `None`，
/// 防止任何路径穿越/查询串注入进入下载地址或临时文件路径。
fn release_asset_url(version: &str, filename: &str) -> Option<String> {
    let clean = normalized_release_version(version)?;
    if !safe_asset_filename(filename) {
        return None;
    }
    Some(format!(
        "https://github.com/{GITHUB_REPO}/releases/download/v{clean}/{filename}"
    ))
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
pub(crate) struct UpdateCheckResult {
    /// 是否由用户手动触发（自动检查仅在发现新版本时提示）。
    manual: bool,
    /// 是否抑制右上角 Toast（由设置窗口前台发起时仅更新设置内联状态）。
    suppress_toast: bool,
    outcome: UpdateCheckOutcome,
}

/// 更新检查线程的兜底发送器：worker 正常返回时发送真实结果；若中途 panic，
/// `Drop` 会把带 `manual`/`suppress_toast` 的 `Failed` 结果补发并唤醒主线程，
/// 避免通道断开导致手动检查静默回落为 `Idle`。
struct UpdateCheckSendGuard {
    tx: mpsc::Sender<UpdateCheckResult>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    manual: bool,
    suppress_toast: bool,
    sent: bool,
}

impl UpdateCheckSendGuard {
    fn new(
        tx: mpsc::Sender<UpdateCheckResult>,
        wake: std::sync::Arc<dyn Fn() + Send + Sync>,
        manual: bool,
        suppress_toast: bool,
    ) -> Self {
        Self {
            tx,
            wake,
            manual,
            suppress_toast,
            sent: false,
        }
    }

    /// 发送正常完成的结果并唤醒主线程；之后 `Drop` 不会再补发失败。
    fn send_result(&mut self, outcome: UpdateCheckOutcome) {
        self.sent = true;
        let _ = self.tx.send(UpdateCheckResult {
            manual: self.manual,
            suppress_toast: self.suppress_toast,
            outcome,
        });
        (self.wake)();
    }
}

impl Drop for UpdateCheckSendGuard {
    fn drop(&mut self) {
        if self.sent {
            return;
        }
        let _ = self.tx.send(UpdateCheckResult {
            manual: self.manual,
            suppress_toast: self.suppress_toast,
            outcome: UpdateCheckOutcome::Failed,
        });
        (self.wake)();
    }
}

/// 后台下载与安装更新的完成结果。
#[derive(Debug, Clone)]
pub(super) enum UpdateDownloadResult {
    /// 已静默替换应用包或完成系统包升级，等待用户点击重启生效。
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    InstalledAndReady { version: String, app_path: PathBuf },
    /// 已完成下载并校验（当前为开发构建或不可自动安装），已通过系统打开安装包或所在目录。
    OpenedDmg { version: String, dmg_path: PathBuf },
    /// 用户取消了系统授权对话框（如 Linux `pkexec`），静默回退到可更新状态。
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Canceled { version: String, release_url: String },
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
pub(crate) struct UpdateDownloadMessage {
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
pub(crate) struct ReleaseNotesResult {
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
        self.window_host.shell.notify_update_state(state);
        self.request_redraw();
    }

    /// 触发指定版本的安装更新（macOS 与 Linux 走应用内下载安装，其他平台打开 Release 页面）。
    pub(super) fn trigger_install_update(&self, version: String, release_url: String) {
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            self.window_host.shell.install_update(version, release_url);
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
        if self.runtime_caches.update_channels.check_rx.is_some() || self.runtime_caches.update_channels.download_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.runtime_caches.update_channels.check_rx = Some(rx);
        self.emit_update_state(UpdateUiState::Checking);
        let wake = self.window_host.wake.clone();
        if !crate::worker::run_blocking(move || {
            let mut guard = UpdateCheckSendGuard::new(tx, wake, manual, suppress_toast);
            let outcome = check_for_updates_blocking();
            guard.send_result(outcome);
        }) {
            self.runtime_caches.update_channels.check_rx = None;
            self.handle_update_outcome(manual, suppress_toast, UpdateCheckOutcome::Failed);
        }
    }

    /// 轮询后台检查更新结果；有状态变化时返回 `true`。
    pub(super) fn poll_update_check(&mut self) -> bool {
        let Some(rx) = self.runtime_caches.update_channels.check_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.runtime_caches.update_channels.check_rx = None;
                self.handle_update_outcome(result.manual, result.suppress_toast, result.outcome);
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.runtime_caches.update_channels.check_rx = None;
                // 正常 worker panic 已由 UpdateCheckSendGuard 转为带原始 flags 的 Failed；
                // 这里兜底通道异常断开，不再静默 Idle：按手动检查可见失败处理。
                self.handle_update_outcome(true, false, UpdateCheckOutcome::Failed);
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
                self.prefs_state.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                self.notify_settings_changed();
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
                self.prefs_state.prefs.last_update_check_secs = now_unix_secs();
                self.schedule_prefs_save();
                self.notify_settings_changed();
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
        let action_label = if cfg!(any(target_os = "macos", target_os = "linux")) {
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
        if self.runtime_caches.update_channels.notes_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.runtime_caches.update_channels.notes_rx = Some(rx);
        if !self.window_host.flags.is_settings_window && self.tabs_state.header_state.toast.tag != NoticeTag::UpdateDownload {
            self.show_notice_level(
                NoticeLevel::Info,
                crate::i18n::tr_fmt!("正在获取 v{current} 更新日志…", "Loading v{current} release notes…"),
            );
            self.tabs_state.header_state.toast.tag = NoticeTag::LoadingReleaseNotes;
        }
        let wake = self.window_host.wake.clone();
        let fallback_cached = cached;
        if !crate::worker::run_blocking(move || {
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
        }) {
            self.runtime_caches.update_channels.notes_rx = None;
            super::links::open_url(&release_tag_url(winc_version::VERSION));
        }
    }

    /// 轮询后台更新日志拉取结果；有状态变化时返回 `true`。
    pub(super) fn poll_release_notes(&mut self) -> bool {
        let Some(rx) = self.runtime_caches.update_channels.notes_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.runtime_caches.update_channels.notes_rx = None;
                if self.tabs_state.header_state.toast.tag == NoticeTag::LoadingReleaseNotes {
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
                self.runtime_caches.update_channels.notes_rx = None;
                if self.tabs_state.header_state.toast.tag == NoticeTag::LoadingReleaseNotes {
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
        if self.runtime_caches.update_channels.download_rx.is_some() {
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
        self.runtime_caches.update_channels.download_rx = Some(rx);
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
            self.tabs_state.header_state.toast.tag = NoticeTag::UpdateDownload;
            self.tabs_state.header_state.toast.until = Some(std::time::Instant::now() + Duration::from_secs(180));
        }
        let wake = self.window_host.wake.clone();
        let bg_release_url = release_url.clone();
        if !crate::worker::run_blocking(move || {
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
        }) {
            self.runtime_caches.update_channels.download_rx = None;
            let reason =
                tr("启动更新下载线程失败", "Failed to start update download").to_owned();
            self.fail_update_download(reason, release_url, suppress_toast);
        }
    }

    /// 轮询后台下载进度与安装结果，同步状态并按需弹出重启或打开镜像提示。
    pub(super) fn poll_update_download(&mut self) -> bool {
        let mut changed = false;
        let mut final_msg: Option<(bool, UpdateDownloadResult)> = None;
        while let Some(rx) = self.runtime_caches.update_channels.download_rx.as_ref() {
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
                                && self.tabs_state.header_state.toast.error.is_some()
                                && self.tabs_state.header_state.toast.tag == NoticeTag::UpdateDownload
                            {
                                self.tabs_state.header_state.toast.error = Some(status_text);
                                self.tabs_state.header_state.toast.until =
                                    Some(std::time::Instant::now() + Duration::from_secs(180));
                            }
                        }
                        UpdateDownloadEvent::Done(result) => {
                            self.runtime_caches.update_channels.download_rx = None;
                            final_msg = Some((msg.suppress_toast, result));
                            break;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.runtime_caches.update_channels.download_rx = None;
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
                    .unwrap_or(if cfg!(target_os = "macos") {
                        "Tinc.dmg"
                    } else {
                        "Tinc"
                    })
                    .to_owned();
                self.emit_update_state(UpdateUiState::OpenedDmg {
                    version: version.clone(),
                    dmg_path,
                });
                if !suppress_toast {
                    let text = if cfg!(target_os = "macos") {
                        crate::i18n::tr_fmt!(
                            "已下载 v{version}（{file}），请在镜像窗口拖入应用程序",
                            "Downloaded v{version} ({file}): drag Tinc.app to Applications"
                        )
                    } else {
                        crate::i18n::tr_fmt!(
                            "已下载并校验 v{version}（{file}），请在文件管理器中打开安装",
                            "Downloaded & verified v{version} ({file}): open it to install"
                        )
                    };
                    self.show_notice_level(NoticeLevel::Success, text);
                }
            }
            UpdateDownloadResult::Canceled {
                version,
                release_url,
            } => {
                self.emit_update_state(UpdateUiState::Available {
                    latest: version,
                    release_url,
                    notes: None,
                });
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
        self.window_host.shell.relaunch(app_path.to_path_buf());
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
    let body = fetch_github_release_api(&release_tag_api_url(version)?)?;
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
    normalized_release_version(tag)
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
    let version = normalized_release_version(raw_tag)?;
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
#[cfg(any(not(target_os = "linux"), test))]
fn dmg_asset_name(version: &str, arch: &str) -> Option<String> {
    let suffix = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return None,
    };
    let clean = normalized_release_version(version)?;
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

    let Some(clean_ver) = normalized_release_version(version) else {
        return fail(tr(
            "更新版本号格式无效，已取消更新",
            "Invalid update version format; update cancelled",
        )
        .to_owned());
    };
    #[cfg(target_os = "linux")]
    let linux_mode = linux::detect_install_mode();
    #[cfg(target_os = "linux")]
    let (asset_name, sums_asset_name) = (
        linux::linux_asset_name(&clean_ver, std::env::consts::ARCH, linux_mode.asset_ext()),
        "SHA256SUMS-linux",
    );
    #[cfg(not(target_os = "linux"))]
    let (asset_name, sums_asset_name) = (
        dmg_asset_name(&clean_ver, std::env::consts::ARCH),
        "SHA256SUMS",
    );
    let Some(dmg_name) = asset_name else {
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

    let Some(dmg_url) = release_asset_url(&clean_ver, &dmg_name) else {
        return fail(
            tr("更新下载地址无效，已取消更新", "Invalid update download URL; update cancelled")
                .to_owned(),
        );
    };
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

    let Some(sums_url) = release_asset_url(&clean_ver, sums_asset_name) else {
        let _ = std::fs::remove_file(&dmg_path);
        return fail(
            tr("更新校验文件地址无效，已取消安装", "Invalid update checksum URL; installation cancelled")
                .to_owned(),
        );
    };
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
    if let Some(app_path) = running_writable_app_bundle() {
        match install_app_from_dmg(&dmg_path, &app_path, &dir) {
            Ok(()) => {
                let _ = std::fs::remove_file(&dmg_path);
                return UpdateDownloadResult::InstalledAndReady {
                    version: clean_ver,
                    app_path,
                };
            }
            Err(UpdateInstallError::Trust(reason)) => {
                // 身份/签名/公证校验失败时 fail-closed，不把被拒绝的 DMG 交给 `open`。
                let _ = std::fs::remove_file(&dmg_path);
                return fail(reason);
            }
            Err(UpdateInstallError::Filesystem) => {}
        }
    }

    #[cfg(target_os = "linux")]
    {
        return match linux::install_verified_package(&linux_mode, &dmg_path, &dir) {
            linux::LinuxInstallOutcome::InstalledAndReady { exe_path } => {
                UpdateDownloadResult::InstalledAndReady {
                    version: clean_ver,
                    app_path: exe_path,
                }
            }
            linux::LinuxInstallOutcome::OpenedPackage { pkg_path } => {
                UpdateDownloadResult::OpenedDmg {
                    version: clean_ver,
                    dmg_path: pkg_path,
                }
            }
            linux::LinuxInstallOutcome::Canceled => UpdateDownloadResult::Canceled {
                version: clean_ver,
                release_url: release_url.to_owned(),
            },
            linux::LinuxInstallOutcome::Failed(reason) => fail(reason),
        };
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(&dmg_path).status();
    }
    #[cfg(not(target_os = "linux"))]
    UpdateDownloadResult::OpenedDmg {
        version: clean_ver,
        dmg_path,
    }
}

fn verify_sha256(path: &Path, expected_hex: &str) -> bool {
    #[cfg(target_os = "macos")]
    let out = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output();
    #[cfg(not(target_os = "macos"))]
    let out = Command::new("sha256sum").arg(path).output();
    let Ok(out) = out else {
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
const TINC_BUNDLE_IDENTIFIER: &str = "com.deeix.tinc";

/// 从 `codesign -d --verbose=4` 输出解析出的签名身份信息。
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CodeSignIdentity {
    identifier: Option<String>,
    team_identifier: Option<String>,
    authorities: Vec<String>,
    adhoc: bool,
}

#[cfg(target_os = "macos")]
impl CodeSignIdentity {
    fn has_developer_id_authority(&self) -> bool {
        self.authorities
            .iter()
            .any(|authority| authority.starts_with("Developer ID Application:"))
    }

    fn has_apple_signature_authority(&self) -> bool {
        self.authorities.iter().any(|authority| {
            authority.starts_with("Developer ID Application:")
                || authority.starts_with("Apple Development:")
        })
    }
}

/// 解析 `codesign -d --verbose=4` 的身份输出（字段按行出现，忽略其它行）。
#[cfg(target_os = "macos")]
fn parse_codesign_identity(output: &str) -> CodeSignIdentity {
    let mut identity = CodeSignIdentity::default();
    for raw in output.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if let Some(value) = line.strip_prefix("Identifier=") {
            let value = value.trim();
            if identity.identifier.is_none() && !value.is_empty() {
                identity.identifier = Some(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("TeamIdentifier=") {
            let value = value.trim();
            if identity.team_identifier.is_none()
                && !value.is_empty()
                && !value.eq_ignore_ascii_case("not set")
            {
                identity.team_identifier = Some(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("Authority=") {
            let value = value.trim();
            if !value.is_empty() {
                identity.authorities.push(value.to_owned());
            }
        } else if line
            .strip_prefix("Signature=")
            .is_some_and(|value| value.trim() == "adhoc")
            || (line.starts_with("CodeDirectory ")
                && line.to_ascii_lowercase().contains("adhoc"))
        {
            identity.adhoc = true;
        }
    }
    identity
}

#[cfg(target_os = "macos")]
fn valid_team_identifier(team_identifier: &str) -> bool {
    !team_identifier.is_empty()
        && team_identifier.len() <= 64
        && team_identifier.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 由当前正在运行的应用签名确定更新应信任的 TeamIdentifier；ad-hoc、缺 Team、
/// 非 `com.deeix.tinc` 标识或非 Apple 开发者签名一律拒绝。
#[cfg(target_os = "macos")]
fn expected_team_identifier(identity: &CodeSignIdentity) -> Result<String, String> {
    if identity.adhoc {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 使用临时签名（ad-hoc），无法建立更新信任锚，已取消自动安装",
            "The running Tinc is ad-hoc signed; cannot establish an update trust anchor",
        )
        .to_owned());
    }
    if identity.identifier.as_deref() != Some(TINC_BUNDLE_IDENTIFIER) {
        return Err(crate::i18n::tr_fmt!(
            "当前运行的 Tinc 签名标识不是 {}，无法建立更新信任锚",
            "The running Tinc is not signed with identifier {}; cannot establish an update trust anchor";
            TINC_BUNDLE_IDENTIFIER
        ));
    }
    let Some(team) = identity
        .team_identifier
        .as_deref()
        .filter(|team| valid_team_identifier(team))
    else {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 缺少有效的签名 TeamIdentifier，无法建立更新信任锚",
            "The running Tinc has no valid signing TeamIdentifier; cannot establish an update trust anchor",
        )
        .to_owned());
    };
    if !identity.has_apple_signature_authority() {
        return Err(crate::i18n::tr(
            "当前运行的 Tinc 不是由 Apple 开发者证书签名，无法建立更新信任锚",
            "The running Tinc is not signed by an Apple developer certificate; cannot establish an update trust anchor",
        )
        .to_owned());
    }
    Ok(team.to_owned())
}

/// 构造绑定 `com.deeix.tinc` 与签名 `TeamIdentifier` 的 codesign 验证要求。
#[cfg(target_os = "macos")]
fn codesign_requirement(team_identifier: &str) -> Option<String> {
    if !valid_team_identifier(team_identifier) {
        return None;
    }
    Some(format!(
        "anchor apple generic and identifier \"{TINC_BUNDLE_IDENTIFIER}\" and certificate leaf[subject.OU] = \"{team_identifier}\""
    ))
}

/// 校验下载包的身份信息：必须非 ad-hoc、标识为 `com.deeix.tinc`、Team 与当前运行应用一致，
/// 且由 Developer ID Application 证书签名。
#[cfg(target_os = "macos")]
fn verify_downloaded_app_identity(
    identity: &CodeSignIdentity,
    expected_team: &str,
) -> Result<(), String> {
    if !valid_team_identifier(expected_team) {
        return Err(crate::i18n::tr(
            "无效的期望 TeamIdentifier，无法校验更新包",
            "Invalid expected TeamIdentifier; cannot verify update package",
        )
        .to_owned());
    }
    if identity.adhoc {
        return Err(crate::i18n::tr(
            "更新包为临时签名（ad-hoc），已拒绝安装",
            "Update package is ad-hoc signed; installation rejected",
        )
        .to_owned());
    }
    if identity.identifier.as_deref() != Some(TINC_BUNDLE_IDENTIFIER) {
        return Err(crate::i18n::tr_fmt!(
            "更新包签名标识不匹配：期望 {}，实际 {}",
            "Update package identifier mismatch: expected {}, got {}";
            TINC_BUNDLE_IDENTIFIER,
            identity.identifier.as_deref().unwrap_or("<missing>")
        ));
    }
    if identity.team_identifier.as_deref() != Some(expected_team) {
        return Err(crate::i18n::tr_fmt!(
            "更新包 TeamIdentifier 不匹配：期望 {}，实际 {}",
            "Update package TeamIdentifier mismatch: expected {}, got {}";
            expected_team,
            identity.team_identifier.as_deref().unwrap_or("<missing>")
        ));
    }
    if !identity.has_developer_id_authority() {
        return Err(crate::i18n::tr(
            "更新包不是 Developer ID Application 签名，已拒绝安装",
            "Update package is not signed with a Developer ID Application certificate; installation rejected",
        )
        .to_owned());
    }
    Ok(())
}

/// 读取应用包/可执行文件的 codesign 身份信息；codesign 不可用或失败时返回错误（调用方 fail-closed）。
#[cfg(target_os = "macos")]
fn read_codesign_identity(app: &Path) -> Result<CodeSignIdentity, String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=4"])
        .arg(app)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 codesign 读取签名身份：{e}",
                "Failed to run codesign to read signing identity: {e}"
            )
        })?;
    let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return Err(crate::i18n::tr_fmt!(
            "无法读取 {} 的签名身份（codesign 退出状态 {}）：{}",
            "Failed to read signing identity of {} (codesign exited with {}): {}";
            app.display(),
            output.status,
            combined.trim()
        ));
    }
    Ok(parse_codesign_identity(&combined))
}

/// 用 codesign 验证更新包满足固定标识 + 团队要求，并复核 Developer ID 身份。
#[cfg(target_os = "macos")]
fn verify_downloaded_app_with_codesign(app: &Path, expected_team: &str) -> Result<(), String> {
    let requirement = codesign_requirement(expected_team).ok_or_else(|| {
        crate::i18n::tr(
            "无效的期望 TeamIdentifier，无法构造签名验证要求",
            "Invalid expected TeamIdentifier; cannot build signature requirement",
        )
        .to_owned()
    })?;
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(app)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 codesign 校验更新包签名：{e}",
                "Failed to run codesign to verify update signature: {e}"
            )
        })?;
    let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return Err(crate::i18n::tr_fmt!(
            "更新包签名校验失败：{}",
            "Update package failed code signature verification: {}";
            combined.trim()
        ));
    }
    let identity = read_codesign_identity(app)?;
    verify_downloaded_app_identity(&identity, expected_team)
}

/// 使用 Gatekeeper（`spctl`）验证更新 DMG 已由 Developer ID 签名且通过 Apple 公证。
/// `spctl` 不可用或评估被拒时返回错误（调用方 fail-closed）。
#[cfg(target_os = "macos")]
fn verify_dmg_notarization(dmg_path: &Path) -> Result<(), String> {
    let output = Command::new("/usr/sbin/spctl")
        .args([
            "-a",
            "-vv",
            "-t",
            "open",
            "--context",
            "context:primary-signature",
        ])
        .arg(dmg_path)
        .output()
        .map_err(|e| {
            crate::i18n::tr_fmt!(
                "无法运行 spctl 校验更新包公证状态：{e}",
                "Failed to run spctl to validate update notarization: {e}"
            )
        })?;
    if !output.status.success() {
        let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
        combined.push_str(&String::from_utf8_lossy(&output.stdout));
        return Err(crate::i18n::tr_fmt!(
            "更新包未通过 Gatekeeper 公证校验：{}",
            "Update package failed Gatekeeper notarization assessment: {}";
            combined.trim()
        ));
    }
    Ok(())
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
enum UpdateInstallError {
    /// 身份/签名/公证校验失败：fail-closed，不再回退到打开 DMG。
    Trust(String),
    /// 挂载、复制或替换失败：保留回退到打开 DMG 的既有行为。
    Filesystem,
}

/// 校验挂载后的 `Tinc.app`：根必须是真实目录，且内部每个符号链接规范化后的真实目标
/// 仍位于 `Tinc.app` 内（不能逃逸到 bundle/mount 之外的宿主路径）。
/// 在 codesign 验证与 ditto 复制之前调用，拒绝恶意 DMG 用符号链接把校验/复制引向宿主文件。
#[cfg(target_os = "macos")]
fn validate_bundle_symlinks(bundle_root: &Path, mount_root: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(bundle_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法读取更新包目录 {}：{e}",
            "Failed to inspect update bundle {}: {e}";
            bundle_root.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(crate::i18n::tr(
            "更新包中的 Tinc.app 不是真实目录（疑似符号链接），已拒绝安装",
            "Tinc.app in the update image is not a real directory (symlink suspected); installation rejected",
        )
        .to_owned());
    }
    let bundle_canon = std::fs::canonicalize(bundle_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法解析更新包目录 {}：{e}",
            "Failed to resolve update bundle {}: {e}";
            bundle_root.display()
        )
    })?;
    let mount_canon = std::fs::canonicalize(mount_root).map_err(|e| {
        crate::i18n::tr_fmt!(
            "无法解析更新挂载目录 {}：{e}",
            "Failed to resolve update mount {}: {e}";
            mount_root.display()
        )
    })?;
    if !bundle_canon.starts_with(&mount_canon) {
        return Err(crate::i18n::tr(
            "更新包 Tinc.app 位于挂载目录之外，已拒绝安装",
            "Update bundle Tinc.app is outside the mounted image; installation rejected",
        )
        .to_owned());
    }
    let mut dirs = vec![bundle_root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| {
            crate::i18n::tr_fmt!(
                "读取更新包目录 {} 失败：{e}",
                "Failed to read update bundle directory {}: {e}";
                dir.display()
            )
        })?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                let target = std::fs::canonicalize(&path).map_err(|e| {
                    crate::i18n::tr_fmt!(
                        "更新包包含无法解析的符号链接 {}：{e}",
                        "Update bundle contains an unresolvable symlink {}: {e}";
                        path.display()
                    )
                })?;
                if !target.starts_with(&bundle_canon) {
                    return Err(crate::i18n::tr_fmt!(
                        "更新包符号链接逃逸出 Tinc.app：{} -> {}",
                        "Update bundle symlink escapes Tinc.app: {} -> {}";
                        path.display(),
                        target.display()
                    ));
                }
            } else if meta.is_dir() {
                dirs.push(path);
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_app_from_dmg(
    dmg_path: &Path,
    app_path: &Path,
    work_dir: &Path,
) -> Result<(), UpdateInstallError> {
    // 信任锚：以当前运行应用的签名 TeamIdentifier 为准，缺失/ad-hoc 时 fail-closed。
    let running_identity =
        read_codesign_identity(app_path).map_err(UpdateInstallError::Trust)?;
    let expected_team =
        expected_team_identifier(&running_identity).map_err(UpdateInstallError::Trust)?;

    // 更新镜像必须已由 Developer ID 签名并通过 Apple 公证（与发布 workflow 的 spctl 门禁一致）。
    verify_dmg_notarization(dmg_path).map_err(UpdateInstallError::Trust)?;

    let mount_dir = work_dir.join(format!("mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mount_dir);
    std::fs::create_dir_all(&mount_dir).map_err(|_| UpdateInstallError::Filesystem)?;

    let attach_ok = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .is_ok_and(|o| o.status.success());
    if !attach_ok {
        let _ = std::fs::remove_dir(&mount_dir);
        return Err(UpdateInstallError::Filesystem);
    }
    let _guard = MountGuard(mount_dir.clone());

    let src_app = mount_dir.join("Tinc.app");
    if !src_app.is_dir() {
        return Err(UpdateInstallError::Filesystem);
    }
    validate_bundle_symlinks(&src_app, &mount_dir).map_err(UpdateInstallError::Trust)?;
    verify_downloaded_app_with_codesign(&src_app, &expected_team)
        .map_err(UpdateInstallError::Trust)?;

    let parent = app_path.parent().ok_or(UpdateInstallError::Filesystem)?;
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
        return Err(UpdateInstallError::Filesystem);
    }

    if std::fs::rename(app_path, &backup).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(UpdateInstallError::Filesystem);
    }
    if std::fs::rename(&staged, app_path).is_err() {
        let _ = std::fs::rename(&backup, app_path);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(UpdateInstallError::Filesystem);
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

/// 严格解析发布版本号：仅接受 `major.minor.patch` 三段数字（可选单个 `v`/`V` 前缀），
/// 拒绝 `-prerelease`/`+build` 后缀、两段版本、前导零、额外字符与路径分隔符。
/// 发布 workflow 只生成这种核心 SemVer；严格模式保证后续 URL/文件名仅由数字和点组成。
fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let core = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if core.is_empty() || core.len() > 63 {
        return None;
    }
    let mut parts = core.split('.');
    let major = parse_release_part(parts.next()?)?;
    let minor = parse_release_part(parts.next()?)?;
    let patch = parse_release_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// 解析版本号的一段：非空、至多 20 位 ASCII 数字、无前导零（`0` 除外）。
fn parse_release_part(part: &str) -> Option<u64> {
    if part.is_empty()
        || part.len() > 20
        || !part.bytes().all(|b| b.is_ascii_digit())
        || (part.len() > 1 && part.starts_with('0'))
    {
        return None;
    }
    part.parse::<u64>().ok()
}

/// 返回通过严格校验后的规范版本核心（去掉首尾空白与单个 `v`/`V` 前缀）。
fn normalized_release_version(raw: &str) -> Option<String> {
    parse_semver(raw)?;
    let trimmed = raw.trim();
    let core = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    Some(core.to_owned())
}

/// 判断 `remote` 是否严格高于 `local`。
pub(crate) fn is_newer(remote: &str, local: &str) -> Option<bool> {
    Some(parse_semver(remote)? > parse_semver(local)?)
}

#[cfg(any(target_os = "linux", test))]
#[path = "update_linux.rs"]
mod linux;

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
