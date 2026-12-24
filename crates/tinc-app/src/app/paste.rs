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
pub(crate) use ssh_control::{
    close_ssh_control_masters, ssh_args_with_control, ssh_args_with_reverse_ipc,
    sweep_stale_ssh_control_sockets,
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

/// 待解析的 SSH 上传目标（耗时探测与 `hc` 解析延迟到后台线程执行，不阻塞 UI 主线程）。
#[derive(Debug)]
pub(crate) enum SshTarget {
    Session(SshSession),
    HcMachine {
        fallback: SshSession,
        hc: hc::HcConfig,
        machine: String,
    },
    DetectFromPs,
}

impl SshTarget {
    fn initial_host(&self) -> String {
        match self {
            Self::Session(s) => s.display_host.clone(),
            Self::HcMachine { machine, .. } => machine.clone(),
            Self::DetectFromPs => "SSH".to_owned(),
        }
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

/// 从 `user@host:port`、`[ipv6]:port` 或 `~/.ssh/config` 主机别名构造 `SshSession`。
pub(crate) fn ssh_session_for_target(target: &str, display_host: Option<String>) -> SshSession {
    let trimmed = target.trim();
    let mut ssh_args = Vec::new();
    let (host_part, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((addr, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|&p| p > 0);
            (addr, port)
        } else {
            (trimmed, None)
        }
    } else if let Some((head, p)) = trimmed.rsplit_once(':')
        && !head.contains(':')
        && let Ok(port) = p.parse::<u16>()
        && port > 0
    {
        (head, Some(port))
    } else {
        (trimmed, None)
    };
    if let Some(port) = port {
        ssh_args.push("-p".to_owned());
        ssh_args.push(port.to_string());
    }
    ssh_args.push("--".to_owned());
    ssh_args.push(host_part.to_owned());
    let display = display_host
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| host_part.rsplit_once('@').map_or(host_part, |(_, h)| h).to_owned());
    SshSession {
        ssh_args,
        display_host: display,
        control_path: None,
    }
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

/// 校验并组装待上传条目列表（不整文件读入内存）。
fn build_upload_items(payload: UploadPayload) -> Result<(Vec<UploadItem>, u64), String> {
    match payload {
        UploadPayload::Image(img) => {
            let Some(png) = img.into_png()? else {
                return Ok((Vec::new(), 0));
            };
            let size = png.len() as u64;
            if size > MAX_UPLOAD {
                return Err(crate::i18n::tr_fmt!("图片大小（{}）超过上传上限（{}）", "Image size ({}) exceeds upload limit ({})"; format_size(size),
                        format_size(MAX_UPLOAD)));
            }
            Ok((
                vec![UploadItem {
                    remote_name: "paste.png".to_owned(),
                    display_name: "paste.png".to_owned(),
                    size,
                    source: UploadSource::Bytes(png),
                }],
                size,
            ))
        }
        UploadPayload::Files(files) => {
            let mut total = 0u64;
            let mut out = Vec::with_capacity(files.len());
            for file in files {
                let meta = std::fs::metadata(&file).map_err(|e| {
                    crate::i18n::tr_fmt!("无法读取 {}：{e}", "Failed to read {}: {e}"; file.display())
                })?;
                if meta.is_dir() {
                    let name = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(crate::i18n::tr("文件夹", "folder"));
                    return Err(crate::i18n::tr_fmt!("暂不支持自动上传文件夹「{name}」到远程", "Automatic upload of folder \"{name}\" to remote is not supported yet"));
                }
                let size = meta.len();
                total = total.saturating_add(size);
                if total > MAX_UPLOAD {
                    return Err(crate::i18n::tr_fmt!("文件总大小（{}）超过上传上限（{}）", "Total file size ({}) exceeds upload limit ({})"; format_size(total),
                            format_size(MAX_UPLOAD)));
                }
                let raw_name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                out.push(UploadItem {
                    remote_name: safe_name(raw_name),
                    display_name: raw_name.to_owned(),
                    size,
                    source: UploadSource::File(file),
                });
            }
            if out.is_empty() {
                return Err(crate::i18n::tr("没有可上传的文件", "No files to upload").to_owned());
            }
            Ok((out, total))
        }
    }
}

/// 构造 SSH 上传/取消清理共用的 `ssh` 命令（ControlMaster 参数选择保持一致）。
fn ssh_upload_command(
    session: &SshSession,
    batch_control: Option<&str>,
    remote_cmd: &str,
) -> Command {
    let mut cmd = Command::new("ssh");
    cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-T"]);
    if let Some(cp) = &session.control_path {
        cmd.args(["-o", "ControlMaster=auto"]);
        cmd.args(["-o", &format!("ControlPath={cp}")]);
        cmd.args(["-o", "ControlPersist=no"]);
    } else if let Some(cp) = batch_control {
        cmd.args(["-o", "ControlMaster=auto"]);
        cmd.args(["-o", &format!("ControlPath={cp}")]);
        cmd.args(["-o", "ControlPersist=30"]);
    }
    cmd.args(&session.ssh_args);
    cmd.arg(remote_cmd);
    cmd
}

/// 取消上传时先关闭 stdin，让远端脚本按既有字节数校验路径自清理半截文件；
/// 宽限期内未退出才强杀本地 `ssh`（随后仍会尝试一次远端 `rm -f` 兜底）。
fn reap_cancelled_upload(child: &mut std::process::Child, grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// 构造远端清理命令：删除本次上传在 `.../tinc/paste` 下生成的指定文件名。
/// 与上传脚本共用同一条 POSIX `sh` 与 `${XDG_CACHE_HOME:-$HOME/.cache}` 约定，不引入新的远端依赖。
fn remote_upload_cleanup_command(files: &[String]) -> String {
    let mut quoted = String::new();
    for file in files {
        quoted.push(' ');
        quoted.push_str(&crate::paths::shell_quote_single(file));
    }
    format!(
        concat!(
            r#"sh -c 'd="${{XDG_CACHE_HOME:-$HOME/.cache}}/tinc/paste"; "#,
            r#"for f in "$@"; do rm -f -- "$d/$f" 2>/dev/null; done; exit 0' _"#,
            "{}"
        ),
        quoted
    )
}

/// 取消/中断上传后尽力在远端删除本次已写入的半截或已完整的目标文件（失败静默，best-effort）。
fn cleanup_remote_upload_files(session: &SshSession, batch_control: Option<&str>, files: &[String]) {
    if files.is_empty() {
        return;
    }
    let remote_cmd = remote_upload_cleanup_command(files);
    let mut cmd = ssh_upload_command(session, batch_control, &remote_cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let deadline = Instant::now() + CANCEL_REMOTE_CLEANUP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// 取消当前文件上传的统一收尾：宽限等待远端自清理 → 兜底远端删除（含本批已完成文件与当前目标）→ 返回 Cancelled。
fn abort_upload_for_cancel(
    child: &mut std::process::Child,
    session: &SshSession,
    batch_control: Option<&str>,
    uploaded_names: &[String],
    current: &str,
    host: &str,
) -> (String, Option<UploadOutcome>) {
    reap_cancelled_upload(child, CANCEL_CLEANUP_GRACE);
    let mut files = uploaded_names.to_vec();
    files.push(current.to_owned());
    cleanup_remote_upload_files(session, batch_control, &files);
    (host.to_owned(), Some(UploadOutcome::Cancelled))
}
/// 在后台线程按 64 KiB 分块将本地文件或截图 PNG 流式上传到 SSH 远端主机，支持实时进度上报与取消。
/// 返回 `(解析后的主机名, 上传结果)`；当 `DetectFromPs` 探测失败且为图片时，已直接落盘本地并发送
/// `PasteEvent::LocalImageSaved`，此时返回 `None`。
fn upload_to_remote(
    target: SshTarget,
    payload: UploadPayload,
    local_png_dir: Option<PathBuf>,
    pane_id: u16,
    ctx: UploadCtx,
) -> (String, Option<UploadOutcome>) {
    if ctx.cancel.load(Ordering::Relaxed) {
        return (target.initial_host(), Some(UploadOutcome::Cancelled));
    }

    let session = match target {
        SshTarget::Session(s) => s,
        SshTarget::HcMachine {
            fallback,
            hc,
            machine,
        } => {
            if let Some(resolved) = hc::resolve_machine_target(&hc, &machine) {
                ssh_session_for_target(&resolved, Some(machine))
            } else {
                fallback
            }
        }
        SshTarget::DetectFromPs => match detect_ssh_from_ps() {
            Some(s) => s,
            None => match payload {
                UploadPayload::Files(files) => {
                    return ("SSH".to_owned(), Some(UploadOutcome::FallbackLocalFiles(files)));
                }
                UploadPayload::Image(img) => {
                    let result = match img.into_png() {
                        Ok(None) => return ("SSH".to_owned(), Some(UploadOutcome::Cancelled)),
                        Ok(Some(png)) => match local_png_dir.as_deref() {
                            Some(dir) => save_local_png(dir, &png).map_err(|e| e.to_string()),
                            None => Err(crate::i18n::tr(
                                "无法创建私有的粘贴缓存目录",
                                "Could not create a private paste cache directory",
                            )
                            .to_owned()),
                        },
                        Err(err) => Err(err),
                    };
                    let _ = ctx.tx.send(PasteEvent::LocalImageSaved {
                        upload_id: Some(ctx.id),
                        pane: pane_id,
                        result,
                    });
                    (ctx.wake)();
                    return ("SSH".to_owned(), None);
                }
            },
        },
    };
    let host = session.display_host.clone();

    if ctx.cancel.load(Ordering::Relaxed) {
        return (host, Some(UploadOutcome::Cancelled));
    }

    let (items, total_bytes) = match build_upload_items(payload) {
        Ok(v) if v.0.is_empty() => return (host, Some(UploadOutcome::Cancelled)),
        Ok(v) => v,
        Err(e) => return (host, Some(UploadOutcome::Failed(e))),
    };

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    // 多文件且没有既有 ControlPath 时，为本次批量上传临时复用连接，并在退出本函数时立即关闭。
    #[cfg(unix)]
    let _batch_guard = BatchControlGuard::new(
        if session.control_path.is_none() && items.len() > 1 {
            crate::paths::ssh_control_dir().map(|d| {
                d.join(format!(
                    "b-{}-{}-{}",
                    std::process::id(),
                    ctx.id,
                    stamp % 100_000
                ))
            })
        } else {
            None
        },
    );
    #[cfg(unix)]
    let batch_control = _batch_guard
        .0
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    #[cfg(not(unix))]
    let batch_control: Option<String> = None;

    let file_count = items.len();
    let started = Instant::now();
    let mut last_emit: Option<Instant> = None;
    let mut sent_total: u64 = 0;
    let mut chunk_buf = vec![0u8; UPLOAD_CHUNK_SIZE];
    let mut uploaded = Vec::with_capacity(file_count);
    // 本批已成功写入的远端文件名（取消时连同当前目标一并 best-effort 清理，避免留下无主文件）。
    let mut uploaded_names: Vec<String> = Vec::with_capacity(file_count);

    let emit_progress = |sent: u64,
                         file_name: &str,
                         file_index: usize,
                         force: bool,
                         last_emit: &mut Option<Instant>| {
        if !force && last_emit.is_some_and(|t| t.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        *last_emit = Some(Instant::now());
        let elapsed = started.elapsed().as_secs_f64();
        let bytes_per_sec = if elapsed >= 0.05 && sent > 0 {
            sent as f64 / elapsed
        } else {
            0.0
        };
        let _ = ctx.tx.send(PasteEvent::RemoteProgress {
            id: ctx.id,
            host: host.clone(),
            sent,
            total: total_bytes,
            bytes_per_sec,
            file_name: file_name.to_owned(),
            file_index,
            file_count,
        });
        (ctx.wake)();
    };

    // 同步实际解析出的主机名与总大小，大文件（≥ 1 MiB）由此立即展示右上角进度条。
    if let Some(first) = items.first() {
        emit_progress(0, &first.display_name, 0, true, &mut last_emit);
    }

    for (idx, item) in items.into_iter().enumerate() {
        if ctx.cancel.load(Ordering::Relaxed) {
            cleanup_remote_upload_files(&session, batch_control.as_deref(), &uploaded_names);
            return (host, Some(UploadOutcome::Cancelled));
        }
        if idx > 0 {
            emit_progress(sent_total, &item.display_name, idx, true, &mut last_emit);
        }

        let remote_file = if idx == 0 {
            format!("{stamp}-{}", item.remote_name)
        } else {
            format!("{stamp}-{idx}-{}", item.remote_name)
        };
        let cleanup = if idx == 0 {
            r#"find "$d" -type f -mtime +7 -exec rm -f {} + 2>/dev/null; "#
        } else {
            ""
        };
        // 远端写入完成后校验字节数，若中断或大小不符自动删除半截文件。
        let remote_cmd = format!(
            concat!(
                r#"sh -c 'd="${{XDG_CACHE_HOME:-$HOME/.cache}}/tinc/paste"; "#,
                r#"mkdir -p "$d" && chmod 700 "$d" || exit 1; "#,
                r#"{cleanup}"#,
                r#"f="$d/$1"; n="$2"; "#,
                r#"cat > "$f" || {{ rm -f "$f"; exit 1; }}; "#,
                r#"got=$(wc -c < "$f" | tr -d " \t\n"); "#,
                r#"if [ "$got" != "$n" ]; then rm -f "$f"; exit 1; fi; "#,
                r#"printf "%s" "$f"' _ {file} {size}"#
            ),
            cleanup = cleanup,
            file = crate::paths::shell_quote_single(&remote_file),
            size = item.size,
        );

        let mut cmd = ssh_upload_command(&session, batch_control.as_deref(), &remote_cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = crate::i18n::tr_fmt!("启动 ssh 上传失败：{e}", "Failed to start ssh upload: {e}");
                return (host, Some(UploadOutcome::Failed(msg)));
            }
        };

        let mut write_err: Option<io::Error> = None;
        if let Some(mut stdin) = child.stdin.take() {
            match item.source {
                UploadSource::File(path) => {
                    let mut file = match std::fs::File::open(&path) {
                        Ok(f) => f,
                        Err(e) => {
                            drop(stdin);
                            reap_cancelled_upload(&mut child, CANCEL_CLEANUP_GRACE);
                            cleanup_remote_upload_files(&session, batch_control.as_deref(), std::slice::from_ref(&remote_file));
                            let msg = crate::i18n::tr_fmt!("读取 {} 失败：{e}", "Failed to read {}: {e}"; path.display());
                            return (host, Some(UploadOutcome::Failed(msg)));
                        }
                    };
                    loop {
                        if ctx.cancel.load(Ordering::Relaxed) {
                            drop(stdin);
                            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
                        }
                        let n = match file.read(&mut chunk_buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) => {
                                drop(stdin);
                                reap_cancelled_upload(&mut child, CANCEL_CLEANUP_GRACE);
                                cleanup_remote_upload_files(&session, batch_control.as_deref(), std::slice::from_ref(&remote_file));
                                let msg = crate::i18n::tr_fmt!("读取 {} 失败：{e}", "Failed to read {}: {e}"; path.display());
                                return (host, Some(UploadOutcome::Failed(msg)));
                            }
                        };
                        if let Err(e) = stdin.write_all(&chunk_buf[..n]) {
                            write_err = Some(e);
                            break;
                        }
                        sent_total = sent_total.saturating_add(n as u64);
                        emit_progress(sent_total, &item.display_name, idx, false, &mut last_emit);
                    }
                }
                UploadSource::Bytes(bytes) => {
                    for chunk in bytes.chunks(UPLOAD_CHUNK_SIZE) {
                        if ctx.cancel.load(Ordering::Relaxed) {
                            drop(stdin);
                            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
                        }
                        if let Err(e) = stdin.write_all(chunk) {
                            write_err = Some(e);
                            break;
                        }
                        sent_total = sent_total.saturating_add(chunk.len() as u64);
                        emit_progress(sent_total, &item.display_name, idx, false, &mut last_emit);
                    }
                }
            }
        }

        if ctx.cancel.load(Ordering::Relaxed) {
            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
        }

        let stdout_handle = child.stdout.take().map(|mut out| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = io::Read::read_to_end(&mut out, &mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|mut err| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = io::Read::read_to_end(&mut err, &mut buf);
                buf
            })
        });
        let status = loop {
            if ctx.cancel.load(Ordering::Relaxed) {
                return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
            }
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let msg = crate::i18n::tr_fmt!("等待 ssh 上传完成失败：{e}", "Failed waiting for ssh upload: {e}");
                    return (host, Some(UploadOutcome::Failed(msg)));
                }
            }
        };
        if ctx.cancel.load(Ordering::Relaxed) {
            return abort_upload_for_cancel(&mut child, &session, batch_control.as_deref(), &uploaded_names, &remote_file, &host);
        }
        let stdout_bytes = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr_bytes = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
            let reason = if !stderr.is_empty() {
                stderr
                    .lines()
                    .last()
                    .unwrap_or(&stderr)
                    .trim()
                    .to_owned()
            } else if let Some(e) = write_err {
                crate::i18n::tr_fmt!("向远程写入数据失败：{e}", "Failed to write data to remote: {e}")
            } else {
                let code = status.code().unwrap_or(-1);
                crate::i18n::tr_fmt!("ssh 退出码 {code}", "ssh exited with code {code}")
            };
            return (host, Some(UploadOutcome::Failed(reason)));
        }
        if let Some(e) = write_err {
            let msg = crate::i18n::tr_fmt!("向远程写入数据失败：{e}", "Failed to write data to remote: {e}");
            return (host, Some(UploadOutcome::Failed(msg)));
        }
        let remote_path = String::from_utf8_lossy(&stdout_bytes).trim().to_owned();
        if remote_path.is_empty() {
            return (
                host,
                Some(UploadOutcome::Failed(
                    crate::i18n::tr("远程未返回保存路径", "Remote did not return a saved path")
                        .to_owned(),
                )),
            );
        }
        uploaded.push(remote_path);
        uploaded_names.push(remote_file);
    }

    (host, Some(UploadOutcome::Done(uploaded)))
}

pub(crate) fn format_size(bytes: u64) -> String {
    const MIB: f64 = (1 << 20) as f64;
    const KIB: f64 = (1 << 10) as f64;
    if bytes >= (1 << 20) {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= (1 << 10) {
        format!("{:.1} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// 读取系统剪贴板里的本地文件列表与原始图片数据（主线程不执行 macOS TIFF→PNG 转码）。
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

    /// 若检测到本机已安装 `herdr-core` 但当前仍使用内置 PTY 且未提示过，在普通主窗口顶部展示一次性保活引导。
    pub(crate) fn maybe_show_hc_guide_notice(&mut self) {
        if self.window_host.flags.is_quick_terminal
            || self.window_host.flags.is_settings_window
            || self.transport_state.hc_runtime.config.backend != hc::TerminalBackend::Local
            || !self.transport_state.hc_runtime.available
            || self.prefs_state.prefs.hc_guide_dismissed
            || self.tabs_state.tabs.is_empty()
            || self.tabs_state.header_state.toast.error.is_some()
        {
            return;
        }
        self.show_notice_with_action(
            NoticeLevel::Info,
            crate::i18n::tr(
                "检测到本机已安装 Herdr，切换后支持远程机器与跨端接管",
                "Herdr detected; switch backend for remote machines & cross-device sync",
            )
            .to_owned(),
            ToastAction {
                label: crate::i18n::tr("立即切换", "Switch Now").to_owned(),
                kind: ToastActionKind::EnableHcBackend,
            },
            Duration::from_secs(20),
        );
    }

    /// 收起当前右上角 Toast（开启动效时原地平滑淡出）。
    pub(crate) fn dismiss_notice(&mut self) {
        let msg = self.tabs_state.header_state.toast.error.take();
        let level = self.tabs_state.header_state.toast.level;
        self.tabs_state.header_state.toast.tag = NoticeTag::Default;
        let action = self.tabs_state.header_state.toast.action.take();
        if action
            .as_ref()
            .is_some_and(|a| matches!(a.kind, ToastActionKind::EnableHcBackend))
            && !self.prefs_state.prefs.hc_guide_dismissed
        {
            self.prefs_state.prefs.hc_guide_dismissed = true;
            self.prefs_state.prefs.save();
            self.notify_settings_changed();
        }
        self.tabs_state.header_state.toast.until = None;
        self.tabs_state.header_state.toast.entered = None;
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
        if let Some(hp) = self.transport_state.hc_runtime.panes.get(&pane_id)
            && let Some((machine, _)) = hp.addr.split_once('/')
            && !machine.is_empty()
        {
            if let Some(found) = self.transport_state.hc_runtime.machines_cache.iter().find(|m| m.name == machine) {
                let target = if found.target.is_empty() {
                    found.name.as_str()
                } else {
                    found.target.as_str()
                };
                return Some(SshTarget::Session(ssh_session_for_target(
                    target,
                    Some(machine.to_owned()),
                )));
            }
            return Some(SshTarget::HcMachine {
                fallback: ssh_session_for_target(machine, Some(machine.to_owned())),
                hc: self.transport_state.hc_runtime.config.clone(),
                machine: machine.to_owned(),
            });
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

    /// 处理从 Finder 拖入的文件或目录：SSH 窗格自动上传到远端，本地窗格直接粘贴转义路径。
    pub(super) fn handle_dropped_file(&mut self, path: &Path) {
        if self.settings.open || self.window_host.confirm.is_some() {
            return;
        }
        let Some((pane_id, ended)) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| (t.id, t.ended.is_some())) else {
            return;
        };
        if self.window_host.flags.crashed || ended {
            return;
        }
        if self.resolve_pane_ssh(pane_id).is_some() {
            // `winit` 会对一次多文件拖放连续派发多个 `DroppedFile` 事件，短窗口聚合避免后者取消前者。
            let deadline = Instant::now() + Duration::from_millis(50);
            if let Some((cur_pane, files, due)) = &mut self.runtime_caches.pending_ssh_drops {
                if *cur_pane == pane_id {
                    files.push(path.to_path_buf());
                    *due = deadline;
                    return;
                }
                self.flush_pending_ssh_drops();
            }
            self.runtime_caches.pending_ssh_drops = Some((pane_id, vec![path.to_path_buf()], deadline));
            return;
        }
        let quoted = format!("{} ", crate::paths::shell_quote_path(path));
        self.paste_text_to_active(&quoted);
    }

    /// 排空已到期的多文件 SSH 拖放批次并合并为单次远端上传。
    pub(super) fn flush_pending_ssh_drops(&mut self) {
        let Some((pane_id, files, _)) = self.runtime_caches.pending_ssh_drops.take() else {
            return;
        };
        if files.is_empty() {
            return;
        }
        if let Some(target) = self.resolve_pane_ssh(pane_id) {
            self.start_remote_upload(pane_id, target, UploadPayload::Files(files));
        } else {
            let quoted = files
                .iter()
                .map(|p| crate::paths::shell_quote_path(p))
                .collect::<Vec<_>>()
                .join(" ")
                + " ";
            if self.tabs_state.tabs.get(self.tabs_state.active).is_some_and(|t| t.id == pane_id) {
                self.paste_text_to_active(&quoted);
            }
        }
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
    pub(super) fn poll_paste_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.transport_state.paste_state.paste_rx.try_recv() {
            changed = true;
            match ev {
                PasteEvent::LocalImageSaved {
                    upload_id,
                    pane,
                    result,
                } => {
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
                        up.host = host;
                        up.sent = sent;
                        up.total = total;
                        up.bytes_per_sec = bytes_per_sec;
                        up.file_name = file_name;
                        up.file_index = file_index;
                        up.file_count = file_count;
                    }
                }
                PasteEvent::RemoteUploaded {
                    id,
                    pane,
                    host,
                    outcome,
                } => {
                    if self.transport_state.paste_state.upload_progress.as_ref().is_some_and(|u| u.id == id) {
                        self.transport_state.paste_state.upload_progress = None;
                    }
                    match outcome {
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
        changed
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

#[cfg(all(test, unix))]
mod upload_cancel_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tinc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remote_upload_cleanup_command_removes_quoted_names_under_paste_dir() {
        let base = temp_dir("upload-cleanup-test");
        let paste = base.join("tinc").join("paste");
        std::fs::create_dir_all(&paste).unwrap();
        let names = vec![
            "123-abc.txt".to_owned(),
            "name with space.txt".to_owned(),
            "quote's.png".to_owned(),
        ];
        for name in &names {
            std::fs::write(paste.join(name), b"x").unwrap();
        }
        std::fs::write(paste.join("keep.txt"), b"x").unwrap();

        let cmd = remote_upload_cleanup_command(&names);
        let status = Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .env("XDG_CACHE_HOME", &base)
            .status()
            .expect("run cleanup script");
        assert!(status.success());
        for name in &names {
            assert!(
                !paste.join(name).exists(),
                "{name} should be removed by cleanup command"
            );
        }
        assert!(paste.join("keep.txt").exists(), "unrelated file must remain");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn reap_cancelled_upload_waits_for_grace_then_kills_stuck_child() {
        let mut quick = Command::new("sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        reap_cancelled_upload(&mut quick, Duration::from_secs(2));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "exited child should be reaped immediately"
        );
        assert!(quick.try_wait().unwrap().is_some());

        let mut stuck = Command::new("sh")
            .args(["-c", "exec sleep 5"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        reap_cancelled_upload(&mut stuck, Duration::from_millis(150));
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100),
            "should wait grace before killing: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "should not wait for full sleep: {elapsed:?}"
        );
        assert!(
            stuck.try_wait().unwrap().is_some(),
            "stuck child must be killed and reaped"
        );
    }
}
