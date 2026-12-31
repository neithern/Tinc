//! 剪贴板文件/截图粘贴与 SSH 远端自动上传。
//!
//! - **本地终端**：粘贴剪贴板文件时插入 Shell 转义后的本地路径；剪贴板无文字而有图片时，将 PNG
//!   存至本地缓存目录（`0700`，保留 7 天）后粘贴其路径。
//! - **SSH 终端**（Tinc 发起的 SSH、`herdr-core` 远端机器、或本地 Shell 手动执行的 `ssh`）：
//!   在后台线程复用 OpenSSH `ControlMaster`（或 `BatchMode=yes`）通过 `ssh` 管道将文件/截图
//!   按 64 KiB 分块流式写入远端 `${XDG_CACHE_HOME:-$HOME/.cache}/tinc/paste`（`chmod 700`，
//!   清理 7 天旧文件），实时上报传输进度并支持取消与远端残缺文件清理，完成后把远端绝对路径
//!   粘贴进原窗格；Finder 拖入文件也复用同一通道。

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::*;

mod ssh_control;
mod ssh_upload;
pub(crate) use ssh_control::{
    close_ssh_control_masters, ssh_args_with_control, sweep_stale_ssh_control_sockets,
};
use ssh_control::BatchControlGuard;

/// 单次上传到远端的最大总字节数（50 MiB，对齐上游 Winc）。
pub(crate) const MAX_UPLOAD: u64 = 50 << 20;

/// 小文件（< 1 MiB）延迟多久后再显示右上角进度条，避免快速上传瞬间闪烁。
pub(crate) const PROGRESS_SHOW_DELAY: Duration = Duration::from_millis(250);

/// 超过该阈值（1 MiB）的文件立即显示上传进度条。
const PROGRESS_IMMEDIATE_BYTES: u64 = 1 << 20;

/// 流式写入 `ssh` 标准输入的分块大小（64 KiB）。
const UPLOAD_CHUNK_SIZE: usize = 64 * 1024;

/// 进度事件节流间隔（约 80ms，约 12fps，足够流畅且不压迫主线程重绘）。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(80);

/// 本地与远端粘贴缓存文件的保留时长（7 天）。
const KEEP_DURATION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// 取消上传时等待远端脚本自行清理半截文件的宽限窗口。
const CANCEL_CLEANUP_GRACE: Duration = Duration::from_secs(2);
/// 取消后额外执行一次远端 `rm -f` 兜底清理的最长等待时间。
const CANCEL_REMOTE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// 窗格关联的 SSH 连接信息（用于复用 `ControlMaster` 上传文件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshSession {
    /// 传给 `ssh` 的连接参数（不含程序名与 `ControlMaster` 选项，保留 `-p`/`-i`/`-J`/`-l`/`-F`/`--`/`target`）。
    pub ssh_args: Vec<String>,
    /// 界面提示用的简短主机名。
    pub display_host: String,
    /// OpenSSH `ControlPath` 复用路径模板（如 `/tmp/tinc-ssh-user/%C`）。
    pub control_path: Option<String>,
}

/// 当前正在进行的 SSH 远端上传进度状态（供右上角进度 Toast 渲染与取消）。
#[derive(Debug, Clone)]
pub(crate) struct UploadProgress {
    pub id: u64,
    pub host: String,
    pub file_name: String,
    pub file_index: usize,
    pub file_count: usize,
    pub sent: u64,
    pub total: u64,
    pub bytes_per_sec: f64,
    pub started_at: Instant,
    pub cancel: Arc<AtomicBool>,
}

impl UploadProgress {
    /// 大文件（≥ 1 MiB）立即显示；小文件延迟 250ms 后才显示，避免一闪而过。
    pub(crate) fn visible(&self) -> bool {
        self.visible_elapsed().is_some()
    }

    /// 返回进度 Toast 从实际可见时刻起经过的时长（用于驱动滑入淡入动画）。
    pub(crate) fn visible_elapsed(&self) -> Option<Duration> {
        let delay = if self.total >= PROGRESS_IMMEDIATE_BYTES {
            Duration::ZERO
        } else {
            PROGRESS_SHOW_DELAY
        };
        self.started_at.elapsed().checked_sub(delay)
    }
}

/// 后台 SSH 上传线程的最终结果。
#[derive(Debug)]
pub(crate) enum UploadOutcome {
    Done(Vec<String>),
    /// 后台 `ps` 探测未找到无歧义 SSH 会话时，回退为本地路径粘贴。
    FallbackLocalFiles(Vec<PathBuf>),
    Cancelled,
    Failed(String),
}

/// 后台粘贴/上传线程回传给主线程的事件。
#[derive(Debug)]
pub(crate) enum PasteEvent {
    /// 本地剪贴板截图已落盘为 PNG。
    LocalImageSaved {
        upload_id: Option<u64>,
        pane: u16,
        result: Result<PathBuf, String>,
    },
    /// SSH 远端文件上传进度更新。
    RemoteProgress {
        id: u64,
        host: String,
        sent: u64,
        total: u64,
        bytes_per_sec: f64,
        file_name: String,
        file_index: usize,
        file_count: usize,
    },
    /// 文件或截图上传至 SSH 远端主机结束。
    RemoteUploaded {
        id: u64,
        pane: u16,
        host: String,
        outcome: UploadOutcome,
    },
    /// Linux 后台剪贴板 PNG 读取完成后回传主线程再启动远端上传（避免空剪贴板误取消进行中的上传）。
    #[cfg(all(unix, not(target_os = "macos")))]
    RemoteImageReady {
        pane: u16,
        target: SshTarget,
        png: Vec<u8>,
    },
}

/// 待解析的 SSH 上传目标（耗时探测延迟到后台线程执行，不阻塞 UI 主线程）。
#[derive(Debug)]
pub(crate) enum SshTarget {
    Session(SshSession),
    DetectFromPs,
}

impl SshTarget {
    fn initial_host(&self) -> String {
        match self {
            Self::Session(s) => s.display_host.clone(),
            Self::DetectFromPs => "SSH".to_owned(),
        }
    }
}

/// 计算 SSH 上传目标指纹，用于在多文件拖放聚合窗口内校验目标主机未发生切换。
fn ssh_target_fingerprint(target: &SshTarget) -> String {
    match target {
        SshTarget::Session(s) => {
            let mut key = String::with_capacity(s.display_host.len() + 32);
            key.push_str(&s.display_host);
            key.push('|');
            for (i, arg) in s.ssh_args.iter().enumerate() {
                if i > 0 {
                    key.push('\0');
                }
                key.push_str(arg);
            }
            key
        }
        SshTarget::DetectFromPs => "ps".to_owned(),
    }
}

/// 剪贴板图片载荷：PNG 直接使用，TIFF / Linux 剪贴板读取延迟到后台线程执行。
enum ClipboardImagePayload {
    Png(Vec<u8>),
    #[cfg(target_os = "macos")]
    Tiff(Vec<u8>),
    #[cfg(all(unix, not(target_os = "macos")))]
    LinuxDeferred {
        wayland_reader: Option<std::io::PipeReader>,
    },
}

impl ClipboardImagePayload {
    /// 解码或后台读取剪贴板 PNG 字节流：`Ok(None)` 表示剪贴板实际无图片（静默忽略）。
    fn into_png(self) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::Png(png) => Ok(Some(png)),
            #[cfg(target_os = "macos")]
            Self::Tiff(tiff) => crate::macos::tiff_to_png(&tiff).map(Some).ok_or_else(|| {
                crate::i18n::tr(
                    "剪贴板 TIFF 图片转换 PNG 失败",
                    "Failed to convert clipboard TIFF image to PNG",
                )
                .to_owned()
            }),
            #[cfg(all(unix, not(target_os = "macos")))]
            Self::LinuxDeferred { wayland_reader } => {
                let timeout = crate::wayland_dnd::CLIPBOARD_PNG_TIMEOUT;
                if let Some(reader) = wayland_reader
                    && let Some(bytes) =
                        crate::wayland_dnd::read_pipe_png_with_timeout(reader, timeout)
                {
                    return Ok(Some(bytes));
                }
                Ok(super::clipboard::read_cli_image_png_with_timeout(timeout))
            }
        }
    }
}

/// 待上传到远端的内容。
enum UploadPayload {
    Files(Vec<PathBuf>),
    Image(ClipboardImagePayload),
}

/// 流式上传的数据源。
enum UploadSource {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// 单个待上传文件条目。
struct UploadItem {
    remote_name: String,
    display_name: String,
    size: u64,
    source: UploadSource,
}

/// 后台上传线程的进度上报与取消上下文。
struct UploadCtx {
    id: u64,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<PasteEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// 从命令行文本（如 OSC 133 正在运行的 `ssh -p 2222 user@host`）解析出 `SshSession`。
pub(crate) fn parse_ssh_command_args(cmdline: &str) -> Option<SshSession> {
    parse_ssh_command_args_inner(cmdline, true)
}

fn parse_ssh_command_args_inner(cmdline: &str, allow_proxy_command: bool) -> Option<SshSession> {
    let words = terminal::command_words(cmdline)?;
    let (prog, rest) = words;
    let base = Path::new(&prog).file_name().and_then(|n| n.to_str())?;
    if base != "ssh" {
        return None;
    }
    parse_ssh_argv(&rest, allow_proxy_command)
}

/// 解析 `ssh` 的参数列表（不含程序名），保留连接必需的选项并提取目标主机。
fn parse_ssh_argv(argv: &[String], allow_proxy_command: bool) -> Option<SshSession> {
    const WITH_ARG: &[u8] = b"BbcDEeFIiJLlmOoPpQRSWw";
    const KEEP_WITH_ARG: &[u8] = b"FiJlp";

    let mut preserved = Vec::new();
    let mut control_path: Option<String> = None;
    let mut target: Option<String> = None;
    let mut i = 0;

    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--" {
            if let Some(dest) = argv.get(i + 1) {
                target = Some(dest.clone());
            }
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            target = Some(arg.clone());
            break;
        }
        let flags = &arg.as_bytes()[1..];
        if flags.len() == 1 && WITH_ARG.contains(&flags[0]) {
            let flag = flags[0];
            let val = argv.get(i + 1)?.clone();
            i += 2;
            match flag {
                b'S' => {
                    if is_valid_control_path(&val) {
                        control_path = Some(val);
                    }
                }
                b'o' => {
                    if let Some(cp) = extract_control_path_opt(&val) {
                        control_path = Some(cp);
                    } else if is_safe_ssh_option(&val, allow_proxy_command) {
                        preserved.push("-o".to_owned());
                        preserved.push(val);
                    }
                }
                c if KEEP_WITH_ARG.contains(&c) => {
                    preserved.push(format!("-{}", char::from(c)));
                    preserved.push(val);
                }
                _ => {}
            }
            continue;
        }
        // 处理紧凑写法（如 `-p2222`、`-lroot`）或组合单字母布尔标志（如 `-4At`）。
        if !flags.is_empty() && WITH_ARG.contains(&flags[0]) && flags.len() > 1 {
            let flag = flags[0];
            let val = arg[2..].to_owned();
            i += 1;
            match flag {
                b'S' => {
                    if is_valid_control_path(&val) {
                        control_path = Some(val);
                    }
                }
                b'o' => {
                    if let Some(cp) = extract_control_path_opt(&val) {
                        control_path = Some(cp);
                    } else if is_safe_ssh_option(&val, allow_proxy_command) {
                        preserved.push("-o".to_owned());
                        preserved.push(val);
                    }
                }
                c if KEEP_WITH_ARG.contains(&c) => {
                    preserved.push(format!("-{}", char::from(c)));
                    preserved.push(val);
                }
                _ => {}
            }
            continue;
        }
        for &b in flags {
            if b == b'4' || b == b'6' {
                preserved.push(format!("-{}", char::from(b)));
            }
        }
        i += 1;
    }

    let dest = target.filter(|s| !s.is_empty() && !s.starts_with('-'))?;
    // 兼容 `ssh://` URI 作为 ssh 目标参数。
    if dest
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("ssh://"))
        && let Some(spec) = parse_ssh_url_spec(&dest)
    {
        let mut ssh_args = preserved;
        ssh_args.extend(spec.ssh_args);
        return Some(SshSession {
            ssh_args,
            display_host: spec.host_name,
            control_path,
        });
    }

    let display_host = dest
        .rsplit_once('@')
        .map_or(dest.as_str(), |(_, h)| h)
        .to_owned();
    preserved.push("--".to_owned());
    preserved.push(dest);
    Some(SshSession {
        ssh_args: preserved,
        display_host,
        control_path,
    })
}

fn is_valid_control_path(cp: &str) -> bool {
    !cp.is_empty()
        && !cp.eq_ignore_ascii_case("none")
        && !cp.chars().any(char::is_control)
}

fn extract_control_path_opt(opt: &str) -> Option<String> {
    let (k, v) = opt
        .split_once('=')
        .or_else(|| opt.split_once(char::is_whitespace))?;
    if k.trim().eq_ignore_ascii_case("ControlPath") {
        let v = v.trim().trim_matches('"').trim_matches('\'');
        if is_valid_control_path(v) {
            return Some(v.to_owned());
        }
    }
    None
}

fn is_safe_ssh_option(opt: &str, allow_proxy_command: bool) -> bool {
    let key = opt
        .split(['=', ' ', '\t'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        key.as_str(),
        "proxyjump"
            | "identityfile"
            | "identitiesonly"
            | "port"
            | "user"
            | "hostname"
            | "stricthostkeychecking"
            | "userknownhostsfile"
            | "certificatefile"
    ) || (allow_proxy_command && key == "proxycommand")
}

/// 当本地 Shell 正在运行 `ssh` 但 OSC 133 未捕获命令行时，通过 `ps` 查找无歧义的本机 `ssh` 进程。
#[cfg(unix)]
fn detect_ssh_from_ps() -> Option<SshSession> {
    let output = Command::new("ps")
        .args(["-xww", "-o", "comm=,args="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut found: Option<SshSession> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((comm, args)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let base = Path::new(comm).file_name().and_then(|n| n.to_str());
        if base != Some("ssh") {
            continue;
        }
        let args = args.trim();
        // 排除后台批量/复用控制进程（如 `-W`、`ControlMaster` 持久进程等无目标或内部调用）。
        if args.contains("BatchMode=yes") || args.contains(" -N ") || args.ends_with(" -N") {
            continue;
        }
        let Some(session) = parse_ssh_command_args_inner(args, false) else {
            continue;
        };
        match &found {
            None => found = Some(session),
            Some(prev) if prev.display_host == session.display_host => {}
            // 本机同时连着多台不同主机且无 OSC 133 命令块信息时，放弃猜测避免传错主机。
            Some(_) => return None,
        }
    }
    found
}

#[cfg(not(unix))]
fn detect_ssh_from_ps() -> Option<SshSession> {
    None
}

/// 把文件名中 Shell 需要引号的字符与 `/` 替换为 `_`，使粘贴后的远端路径尽量无需引号。
pub(crate) fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || matches!(c, '.' | '_' | '-' | '+' | '@')
                || (!c.is_ascii() && !c.is_whitespace() && !c.is_control())
            {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// 将剪贴板 PNG 图片保存到本地粘贴缓存目录（`0700`，自动清理 7 天前旧截图），返回文件路径。
pub(crate) fn save_local_png(dir: &Path, png: &[u8]) -> io::Result<PathBuf> {
    #[cfg(unix)]
    let dir = tinc_pty::secure_private_dir(dir).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::i18n::tr(
                "粘贴缓存目录不安全（符号链接、属主不符或权限过宽）",
                "Paste cache directory is not private (symlink, wrong owner or insecure mode)",
            ),
        )
    })?;
    #[cfg(not(unix))]
    let dir = {
        std::fs::create_dir_all(dir)?;
        dir.to_path_buf()
    };
    let dir = dir.as_path();
    let now = SystemTime::now();
    if let Some(cutoff) = now.checked_sub(KEEP_DURATION) {
        remove_old_local_pngs(dir, cutoff);
    }
    let stamp = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut n = 0u32;
    loop {
        let filename = if n == 0 {
            format!("{stamp}-paste.png")
        } else {
            format!("{stamp}-{n}-paste.png")
        };
        let path = dir.join(filename);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                file.write_all(png)?;
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && n < 100 => n += 1,
            Err(err) => return Err(err),
        }
    }
}

fn remove_old_local_pngs(dir: &Path, cutoff: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "png")
            && let Ok(file_type) = entry.file_type()
            && file_type.is_file()
            && let Ok(meta) = entry.metadata()
            && meta.modified().is_ok_and(|t| t < cutoff)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(crate) use ssh_upload::format_size;
use ssh_upload::upload_to_remote;

impl TincApp {
    fn read_clipboard_files(&mut self) -> Vec<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::clipboard_files()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.clipboard_mut()
                .map(Clipboard::get_file_list)
                .unwrap_or_default()
        }
        #[cfg(not(unix))]
        {
            Vec::new()
        }
    }

    fn read_clipboard_image(&mut self) -> Option<ClipboardImagePayload> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::pasteboard_image_raw().map(|img| match img {
                crate::macos::ClipboardImage::Png(png) => ClipboardImagePayload::Png(png),
                crate::macos::ClipboardImage::Tiff(tiff) => ClipboardImagePayload::Tiff(tiff),
            })
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Some(ClipboardImagePayload::LinuxDeferred {
                wayland_reader: crate::wayland_dnd::begin_clipboard_png_read(),
            })
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

/// 将需要即时注意的 Toast 同步给 `VoiceOver`；非 macOS 或 Info/Success 级别为空操作。
fn announce_native_notice(level: NoticeLevel, msg: &str) {
    #[cfg(target_os = "macos")]
    match level {
        NoticeLevel::Error => crate::macos::announce(msg, 90),
        NoticeLevel::Warning => crate::macos::announce(msg, 50),
        NoticeLevel::Success | NoticeLevel::Info => {}
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (level, msg);
}

impl TincApp {
    /// 显示一条自动消失的右上角提示信息（默认为 Error 级别；成功/警告/提示请使用 [`Self::show_notice_level`]）。
    pub(crate) fn show_notice(&mut self, msg: String) {
        self.show_notice_level(NoticeLevel::Error, msg);
    }

    /// 按显式严重级别显示一条自动消失的右上角 Toast。
    pub(crate) fn show_notice_level(&mut self, level: NoticeLevel, msg: String) {
        announce_native_notice(level, &msg);
        let now = Instant::now();
        self.tabs_state.header_state.toast.error = Some(msg);
        self.tabs_state.header_state.toast.level = level;
        self.tabs_state.header_state.toast.tag = NoticeTag::Default;
        self.tabs_state.header_state.toast.action = None;
        self.tabs_state.header_state.toast.leaving = None;
        self.tabs_state.header_state.toast.entered = Some(now);
        self.tabs_state.header_state.toast.until = Some(now + Duration::from_secs(6));
        self.request_redraw();
    }

    /// 显示一条带操作按钮的右上角 Toast（点击按钮执行对应动作并关闭）。
    pub(crate) fn show_notice_with_action(
        &mut self,
        level: NoticeLevel,
        msg: String,
        action: ToastAction,
        ttl: Duration,
    ) {
        announce_native_notice(level, &msg);
        let now = Instant::now();
        self.tabs_state.header_state.toast.error = Some(msg);
        self.tabs_state.header_state.toast.level = level;
        self.tabs_state.header_state.toast.tag = NoticeTag::Default;
        self.tabs_state.header_state.toast.action = Some(action);
        self.tabs_state.header_state.toast.leaving = None;
        self.tabs_state.header_state.toast.entered = Some(now);
        self.tabs_state.header_state.toast.until = Some(now + ttl);
        self.request_redraw();
    }

    /// 收起当前右上角 Toast（开启动效时原地平滑淡出）。
    pub(crate) fn dismiss_notice(&mut self) {
        let msg = self.tabs_state.header_state.toast.error.take();
        let level = self.tabs_state.header_state.toast.level;
        self.tabs_state.header_state.toast.tag = NoticeTag::Default;
        let action = self.tabs_state.header_state.toast.action.take();
        self.tabs_state.header_state.toast.until = None;
        self.tabs_state.header_state.toast.entered = None;
        if matches!(
            self.tabs_state.header_state.hover_state.hover,
            Some(HeaderHit::Toast | HeaderHit::DismissError | HeaderHit::ErrorAction)
        ) {
            self.tabs_state.header_state.hover_state.hover = None;
        }
        if let Some(msg) = msg
            && self.animations_enabled()
        {
            self.tabs_state.header_state.toast.leaving = Some((msg, level, action, Instant::now()));
        } else {
            self.tabs_state.header_state.toast.leaving = None;
        }
        self.request_redraw();
    }

    /// 取消当前正在进行的 SSH 远端文件上传。
    pub(crate) fn cancel_upload(&mut self) {
        if let Some(up) = self.transport_state.paste_state.upload_progress.take() {
            up.cancel.store(true, Ordering::Relaxed);
            self.request_redraw();
        }
    }

    /// 识别指定窗格当前是否处于 SSH 远端会话中（纯内存判断，不在 UI 线程执行 `ps` 或文件 I/O）：
    /// 1. Tinc 发起的 SSH 标签（带 `OpenSSH` `ControlMaster` 复用）；
    /// 2. `herdr-core`（`hc`）远端机器窗格；
    /// 3. 本地 Shell 中手动运行的 `ssh`（优先 OSC 133 运行中命令块，否则标记由后台 `ps` 探测）。
    pub(super) fn is_pane_ssh(&self, pane_id: u16) -> bool {
        self.resolve_pane_ssh(pane_id).is_some()
    }

    fn resolve_pane_ssh(&self, pane_id: u16) -> Option<SshTarget> {
        if let Some(session) = self.transport_state.paste_state.pane_ssh.get(&pane_id) {
            return Some(SshTarget::Session(session.clone()));
        }
        let pane = self.pane_by_id(pane_id)?;
        let running_ssh_cmd = pane
            .blocks
            .last()
            .filter(|b| b.running())
            .map(|b| b.text.trim())
            .filter(|s| !s.is_empty());
        if let Some(cmd) = running_ssh_cmd
            && let Some(session) = parse_ssh_command_args(cmd)
        {
            return Some(SshTarget::Session(session));
        }
        let proc_base = Path::new(&pane.process)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&pane.process);
        if proc_base == "ssh" {
            return Some(SshTarget::DetectFromPs);
        }
        None
    }

    /// 粘贴剪贴板中的文件或截图：
    /// - 文件优先于文字（从 Finder 复制文件时剪贴板同时带文件名文字）；
    /// - 图片仅在剪贴板无文字（`text_empty` 为真）时处理；
    /// - 本地窗格直接粘贴路径/落盘 PNG，SSH 窗格在后台上传到远端后粘贴远端路径。
    ///
    /// 返回 `true` 表示已接管处理；返回 `false` 时由调用方按普通文本粘贴。
    pub(super) fn paste_files_or_image(&mut self, pane_id: u16, text_empty: bool) -> bool {
        let files = self.read_clipboard_files();
        if let Some(target) = self.resolve_pane_ssh(pane_id) {
            if !files.is_empty() {
                self.start_remote_upload(pane_id, target, UploadPayload::Files(files));
                return true;
            }
            if text_empty
                && let Some(img) = self.read_clipboard_image()
            {
                #[cfg(all(unix, not(target_os = "macos")))]
                if matches!(img, ClipboardImagePayload::LinuxDeferred { .. }) {
                    let tx = self.transport_state.paste_state.paste_tx.clone();
                    let wake = Arc::clone(&self.window_host.wake);
                    let _ = crate::worker::run_blocking(move || match img.into_png() {
                        Ok(Some(png)) => {
                            let _ = tx.send(PasteEvent::RemoteImageReady {
                                pane: pane_id,
                                target,
                                png,
                            });
                            wake();
                        }
                        Ok(None) => {}
                        Err(err) => {
                            let _ = tx.send(PasteEvent::LocalImageSaved {
                                upload_id: None,
                                pane: pane_id,
                                result: Err(err),
                            });
                            wake();
                        }
                    });
                    return true;
                }
                self.start_remote_upload(pane_id, target, UploadPayload::Image(img));
                return true;
            }
            return false;
        }

        if !files.is_empty() {
            let text = files
                .iter()
                .map(|p| crate::paths::shell_quote_path(p))
                .collect::<Vec<_>>()
                .join(" ");
            self.paste_text_to_active(&text);
            return true;
        }
        if text_empty
            && let Some(img) = self.read_clipboard_image()
        {
            let tx = self.transport_state.paste_state.paste_tx.clone();
            let wake = Arc::clone(&self.window_host.wake);
            let dir = crate::paths::paste_cache_dir();
            let _ = crate::worker::run_blocking(move || {
                let result = match img.into_png() {
                    Ok(None) => return,
                    Ok(Some(png)) => match dir {
                        Some(dir) => save_local_png(&dir, &png).map_err(|e| e.to_string()),
                        None => Err(crate::i18n::tr(
                            "无法创建私有的粘贴缓存目录",
                            "Could not create a private paste cache directory",
                        )
                        .to_owned()),
                    },
                    Err(err) => Err(err),
                };
                let _ = tx.send(PasteEvent::LocalImageSaved {
                    upload_id: None,
                    pane: pane_id,
                    result,
                });
                wake();
            });
            return true;
        }
        false
    }

    /// 处理从文件管理器拖入的文件或目录：按落点定位分屏窗格，SSH 窗格自动上传到远端，本地窗格定向粘贴转义路径。
    pub(super) fn handle_dropped_file(&mut self, path: &Path) {
        if self.settings.open || self.window_host.confirm.is_some() || self.window_host.flags.crashed {
            return;
        }
        let (mx, my) = self.pointer.input_state.mouse;
        let Some((pane_id, ended)) = self.pane_and_rect_at(mx, my).map(|(p, _)| (p.id, p.ended.is_some())) else {
            return;
        };
        if ended {
            return;
        }
        if let Some(target) = self.resolve_pane_ssh(pane_id) {
            let target_key = ssh_target_fingerprint(&target);
            // `winit` 会对一次多文件拖放连续派发多个 `DroppedFile` 事件，短窗口聚合避免后者取消前者。
            let deadline = Instant::now() + Duration::from_millis(50);
            if let Some(batch) = &mut self.runtime_caches.pending_ssh_drops {
                if batch.pane_id == pane_id && batch.target_key == target_key {
                    batch.files.push(path.to_path_buf());
                    batch.due = deadline;
                    return;
                }
                self.flush_pending_ssh_drops();
            }
            self.runtime_caches.pending_ssh_drops = Some(super::ui_state::PendingSshDrops {
                pane_id,
                target_key,
                files: vec![path.to_path_buf()],
                due: deadline,
            });
            return;
        }
        let quoted = format!("{} ", crate::paths::shell_quote_path(path));
        self.paste_text_to_pane(pane_id, &quoted);
    }

    /// 排空已到期的多文件 SSH 拖放批次并合并为单次远端上传；若期间窗格已退出或切换主机则安全中止。
    pub(super) fn flush_pending_ssh_drops(&mut self) {
        let Some(batch) = self.runtime_caches.pending_ssh_drops.take() else {
            return;
        };
        if batch.files.is_empty() {
            return;
        }
        if !self.pane_by_id(batch.pane_id).is_some_and(|p| p.ended.is_none()) {
            return;
        }
        let Some(target) = self.resolve_pane_ssh(batch.pane_id) else {
            return;
        };
        if ssh_target_fingerprint(&target) != batch.target_key {
            return;
        }
        self.start_remote_upload(batch.pane_id, target, UploadPayload::Files(batch.files));
    }

    fn start_remote_upload(&mut self, pane_id: u16, target: SshTarget, payload: UploadPayload) {
        // 主线程仅做内存元数据提取，文件 `metadata` / `is_dir`、TIFF 转 PNG 与 `ps` 探测全部放到后台线程。
        let (first_name, file_count, initial_total) = match &payload {
            UploadPayload::Files(files) => {
                let first_name = files
                    .first()
                    .and_then(|f| f.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_owned();
                (first_name, files.len(), 0)
            }
            UploadPayload::Image(img) => {
                let initial_size = match img {
                    ClipboardImagePayload::Png(png) => {
                        let size = png.len() as u64;
                        if size > MAX_UPLOAD {
                            self.show_notice(crate::i18n::tr_fmt!("图片大小（{}）超过远程上传上限（{}）", "Image size ({}) exceeds remote upload limit ({})"; format_size(size),
                                    format_size(MAX_UPLOAD)));
                            return;
                        }
                        size
                    }
                    #[cfg(target_os = "macos")]
                    ClipboardImagePayload::Tiff(_) => 0,
                    #[cfg(all(unix, not(target_os = "macos")))]
                    ClipboardImagePayload::LinuxDeferred { .. } => 0,
                };
                ("paste.png".to_owned(), 1, initial_size)
            }
        };

        // 若已有前一次上传仍在进行，先置取消标志再由新上传接管进度条。
        if let Some(prev) = self.transport_state.paste_state.upload_progress.take() {
            prev.cancel.store(true, Ordering::Relaxed);
        }

        self.transport_state.paste_state.upload_seq = self.transport_state.paste_state.upload_seq.wrapping_add(1);
        let id = self.transport_state.paste_state.upload_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let initial_host = target.initial_host();
        self.transport_state.paste_state.upload_progress = Some(Box::new(UploadProgress {
            id,
            host: initial_host,
            file_name: first_name,
            file_index: 0,
            file_count,
            sent: 0,
            total: initial_total,
            bytes_per_sec: 0.0,
            started_at: Instant::now(),
            cancel: Arc::clone(&cancel),
        }));
        self.request_redraw();

        let tx = self.transport_state.paste_state.paste_tx.clone();
        let wake = Arc::clone(&self.window_host.wake);
        let local_png_dir = crate::paths::paste_cache_dir();
        let _ = crate::worker::run_blocking(move || {
            let ctx = UploadCtx {
                id,
                cancel,
                tx: tx.clone(),
                wake: Arc::clone(&wake),
            };
            let (host, outcome) = upload_to_remote(target, payload, local_png_dir, pane_id, ctx);
            if let Some(outcome) = outcome {
                let _ = tx.send(PasteEvent::RemoteUploaded {
                    id,
                    pane: pane_id,
                    host,
                    outcome,
                });
                wake();
            }
        });
    }

    /// 消费后台粘贴/上传线程回传的事件，更新进度、完成路径粘贴或展示状态提示。
    pub(super) fn poll_paste_events(&mut self) -> super::helper::PollOutcome {
        let mut outcome = super::helper::PollOutcome::None;
        while let Ok(ev) = self.transport_state.paste_state.paste_rx.try_recv() {
            match ev {
                PasteEvent::LocalImageSaved {
                    upload_id,
                    pane,
                    result,
                } => {
                    outcome = super::helper::PollOutcome::Full;
                    if let Some(id) = upload_id
                        && self.transport_state.paste_state.upload_progress.as_ref().is_some_and(|u| u.id == id)
                    {
                        self.transport_state.paste_state.upload_progress = None;
                    }
                    match result {
                        Ok(path) => {
                            let text = crate::paths::shell_quote_path(&path);
                            if self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id == pane) {
                                self.paste_text_to_active(&text);
                            } else if let Some(modes) = self
                                .pane_by_id(pane)
                                .filter(|p| p.ended.is_none())
                                .map(|p| p.modes)
                            {
                                let mut bytes = Vec::new();
                                input::paste(&text, modes, &mut bytes);
                                self.send_bytes_to_pane(pane, bytes);
                                self.show_notice_level(NoticeLevel::Success, crate::i18n::tr_fmt!("剪贴板图片已保存至 {text}", "Clipboard image saved to {text}"));
                            } else {
                                self.show_notice_level(NoticeLevel::Success, crate::i18n::tr_fmt!("剪贴板图片已保存至 {text}", "Clipboard image saved to {text}"));
                            }
                        }
                        Err(err) => {
                            self.show_notice_level(NoticeLevel::Error, crate::i18n::tr_fmt!("保存剪贴板图片失败：{err}", "Failed to save clipboard image: {err}"));
                        }
                    }
                }
                PasteEvent::RemoteProgress {
                    id,
                    host,
                    sent,
                    total,
                    bytes_per_sec,
                    file_name,
                    file_index,
                    file_count,
                } => {
                    if let Some(up) = self.transport_state.paste_state.upload_progress.as_mut()
                        && up.id == id
                    {
                        let already_visible = up.visible();
                        up.host = host;
                        up.sent = sent;
                        up.total = total;
                        up.bytes_per_sec = bytes_per_sec;
                        up.file_name = file_name;
                        up.file_index = file_index;
                        up.file_count = file_count;
                        if already_visible && outcome == super::helper::PollOutcome::None {
                            outcome = super::helper::PollOutcome::ToastProgress;
                        } else if !already_visible {
                            // 尚在 300ms 延迟显现期内，不触发无意义重绘；到期后由 `next_wake` 唤醒显现。
                        }
                    }
                }
                PasteEvent::RemoteUploaded {
                    id,
                    pane,
                    host,
                    outcome: upload_outcome,
                } => {
                    outcome = super::helper::PollOutcome::Full;
                    if self.transport_state.paste_state.upload_progress.as_ref().is_some_and(|u| u.id == id) {
                        self.transport_state.paste_state.upload_progress = None;
                    }
                    match upload_outcome {
                        UploadOutcome::Done(paths) => {
                            let text = paths
                                .iter()
                                .map(|p| crate::paths::shell_quote_path(Path::new(p)))
                                .collect::<Vec<_>>()
                                .join(" ");
                            if self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id == pane) {
                                self.paste_text_to_active(&text);
                            } else {
                                if let Some(modes) = self
                                    .pane_by_id(pane)
                                    .filter(|p| p.ended.is_none())
                                    .map(|p| p.modes)
                                {
                                    let mut bytes = Vec::new();
                                    input::paste(&text, modes, &mut bytes);
                                    self.send_bytes_to_pane(pane, bytes);
                                }
                                self.show_notice_level(NoticeLevel::Success, crate::i18n::tr_fmt!("已上传至 {host}：{text}", "Uploaded to {host}: {text}"));
                            }
                        }
                        UploadOutcome::FallbackLocalFiles(files) => {
                            let text = files
                                .iter()
                                .map(|p| crate::paths::shell_quote_path(p))
                                .collect::<Vec<_>>()
                                .join(" ");
                            if self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id == pane) {
                                self.paste_text_to_active(&text);
                            } else if let Some(modes) = self
                                .pane_by_id(pane)
                                .filter(|p| p.ended.is_none())
                                .map(|p| p.modes)
                            {
                                let mut bytes = Vec::new();
                                input::paste(&text, modes, &mut bytes);
                                self.send_bytes_to_pane(pane, bytes);
                            }
                        }
                        UploadOutcome::Cancelled => {}
                        UploadOutcome::Failed(err) => {
                            self.show_notice(crate::i18n::tr_fmt!("上传到 {host} 失败：{err}", "Failed to upload to {host}: {err}"));
                        }
                    }
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                PasteEvent::RemoteImageReady { pane, target, png } => {
                    if self.pane_by_id(pane).is_some_and(|p| p.ended.is_none()) {
                        self.start_remote_upload(
                            pane,
                            target,
                            UploadPayload::Image(ClipboardImagePayload::Png(png)),
                        );
                    }
                }
            }
        }
        outcome
    }
}


#[cfg(test)]
mod tests;

#[cfg(test)]
mod paste_cache_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn save_local_png_requires_private_real_dir_and_writes_0600_file() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("tinc-paste-save-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("private");
        let path = save_local_png(&dir, b"png-bytes").expect("should save into new private dir");
        assert_eq!(std::fs::read(&path).unwrap(), b"png-bytes");
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // 符号链接目录必须被拒绝，且不得通过 set_permissions 跟随链接改动受害者目录权限。
        let victim = base.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = base.join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        assert!(save_local_png(&link, b"x").is_err());
        assert_eq!(
            std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn save_local_png_refuses_insecure_existing_dir_without_chmod() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("tinc-paste-insecure-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("insecure");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(save_local_png(&dir, b"x").is_err());
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o777
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

