//! 远端 Tinc 协作 — 阶段一：
//! - 复用已建立的 OpenSSH `ControlMaster` 旁路静默探测远端 `tinc` / `tinc-pty` / `acp-tty` 与已安装 Agent；
//! - 主机级 5 分钟 TTL 缓存与在途去重，零阻塞主线程，绝不触发二次密码提示或新建登录连接；
//! - SSH 窗格远端文件路径解析、受限（≤10 MiB）流式拉取与本地安全临时目录预览（macOS Quick Look / Linux 系统打开）。

#![allow(unsafe_code)]

pub(crate) mod daemon_fwd;

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use winc_pty::protocol::ToHelper;

use crate::agent::AgentKind;
use crate::i18n::{tr, tr_fmt};
use crate::ipc::remote_proxy::RemoteIpcProxyGuard;

use super::layout::TabLayout;
use super::paste::SshSession;
use super::settings::prefs::CustomAgentConfig;
use super::terminal::TermTab;
use super::{LinkTarget, NoticeLevel, SCROLLBACK, TincApp, terminal};

/// 远端能力探测结果缓存有效期（5 分钟）。
pub(crate) const REMOTE_CAP_TTL: Duration = Duration::from_secs(5 * 60);
/// 远端能力探测命令超时上限（6 秒）。
const REMOTE_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// 远端能力探测最大读取输出（64 KiB，防御异常脚本输出）。
const REMOTE_PROBE_MAX_BYTES: usize = 64 * 1024;
/// 远端文件本地预览单文件体积上限（10 MiB）。
pub(crate) const MAX_REMOTE_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
/// 远端文件拉取超时上限（10 秒）。
const REMOTE_PREVIEW_TIMEOUT: Duration = Duration::from_secs(10);

/// 远端主机已探测到的 Tinc 组件与 CLI Agent 能力快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteCapabilities {
    /// 远端 `tinc --version` 提取的洁净版本号（如 `0.4.58`）。
    pub(crate) tinc_version: Option<String>,
    /// 远端是否安装 `tinc-pty`。
    pub(crate) has_tinc_pty: bool,
    /// 远端是否安装 `acp-tty`。
    pub(crate) has_acp_tty: bool,
    /// 远端已安装 CLI Agent 位掩码（按 `AgentKind::bit()` 编码）。
    pub(crate) remote_agents_mask: u32,
    /// 远端探测命中的用户自定义 Agent 名称列表（若配置了 `acp: true` 则同时要求远端具备 `acp-tty`）。
    pub(crate) remote_custom_agents: Vec<String>,
    /// 探测完成时刻（用于 5 分钟 TTL 判断）。
    pub(crate) probed_at: Instant,
}

impl RemoteCapabilities {
    /// 当前快照是否仍在 5 分钟 TTL 有效期内。
    pub(crate) fn is_fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.probed_at) < REMOTE_CAP_TTL
    }

    /// 是否探测到任意远端 Tinc 组件或 CLI Agent。
    pub(crate) fn has_any(&self) -> bool {
        self.tinc_version.is_some()
            || self.has_tinc_pty
            || self.has_acp_tty
            || self.remote_agents_mask != 0
            || !self.remote_custom_agents.is_empty()
    }

    /// 构造用于标签悬停 Tooltip 的紧凑单行双语摘要（仅在悬停构建时调用，不在 `view::draw` 热路径分配）。
    pub(crate) fn tooltip_summary(&self) -> Option<String> {
        if !self.has_any() {
            return None;
        }
        let mut sections: Vec<String> = Vec::new();
        let mut tinc_parts: Vec<String> = Vec::new();
        if let Some(ver) = &self.tinc_version {
            tinc_parts.push(tr_fmt!("远端 Tinc v{ver}", "Remote Tinc v{ver}"));
        }
        if self.has_tinc_pty {
            tinc_parts.push("tinc-pty".to_owned());
        }
        if self.has_acp_tty {
            tinc_parts.push("acp-tty".to_owned());
        }
        if !tinc_parts.is_empty() {
            sections.push(tinc_parts.join(" · "));
        }
        if self.remote_agents_mask != 0 || !self.remote_custom_agents.is_empty() {
            let mut names: Vec<&str> = AgentKind::ALL
                .into_iter()
                .filter(|&k| k != AgentKind::DshTty && (self.remote_agents_mask & k.bit()) != 0)
                .map(AgentKind::display_name)
                .collect();
            for custom in &self.remote_custom_agents {
                if !names.iter().any(|n| n.eq_ignore_ascii_case(custom)) {
                    names.push(custom.as_str());
                }
            }
            if !names.is_empty() {
                let shown = if names.len() <= 3 {
                    names.join(", ")
                } else {
                    format!("{}, +{}", names[..3].join(", "), names.len() - 3)
                };
                sections.push(tr_fmt!("远端 Agent：{shown}", "Remote Agents: {shown}"));
            }
        }
        (!sections.is_empty()).then(|| sections.join(" · "))
    }
}

/// 后台远端协作工作线程回传主线程的事件。
pub(crate) enum RemoteCollabEvent {
    Capabilities {
        host: String,
        caps: Option<RemoteCapabilities>,
    },
    PreviewReady {
        host: String,
        remote_path: String,
        local_path: PathBuf,
    },
    PreviewFailed {
        host: String,
        remote_path: String,
        reason: String,
    },
    DaemonForwardReady {
        host: String,
        session: SshSession,
        guard: daemon_fwd::RemoteDaemonForwardGuard,
        client: Box<tinc_pty::client::DaemonClient>,
    },
    DaemonForwardFailed {
        host: String,
        reason: String,
    },
}

/// 远端协作运行时状态（装箱存放于 `RuntimeCaches`，不增加 `TincApp` 栈体积）。
pub(crate) struct RemoteCollabState {
    pub(crate) cache: HashMap<String, RemoteCapabilities>,
    pub(crate) in_flight: HashSet<String>,
    pub(crate) preview_in_flight: HashSet<(String, String)>,
    pub(crate) pane_ipc_proxies: HashMap<u16, RemoteIpcProxyGuard>,
    pub(crate) daemon_forwards: HashMap<PathBuf, daemon_fwd::RemoteDaemonForwardGuard>,
    pub(crate) daemon_forward_in_flight: HashSet<String>,
    pub(crate) tx: mpsc::Sender<RemoteCollabEvent>,
    pub(crate) rx: mpsc::Receiver<RemoteCollabEvent>,
}

impl Default for RemoteCollabState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cache: HashMap::new(),
            in_flight: HashSet::new(),
            preview_in_flight: HashSet::new(),
            pane_ipc_proxies: HashMap::new(),
            daemon_forwards: HashMap::new(),
            daemon_forward_in_flight: HashSet::new(),
            tx,
            rx,
        }
    }
}

/// 构造严格复用已建立 OpenSSH `ControlMaster` 的静默只读 `ssh` 命令：
/// 强制 `-o BatchMode=yes -o ControlMaster=no -o ConnectTimeout=5 -T`，绝不触发二次密码提示或新建连接。
fn build_control_master_ssh_cmd(session: &SshSession, remote_cmd: &str) -> Option<Command> {
    let cp = session.control_path.as_deref()?.trim();
    if cp.is_empty() || session.ssh_args.is_empty() {
        return None;
    }
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ControlMaster=no",
        "-o",
        &format!("ControlPath={cp}"),
        "-o",
        "ConnectTimeout=5",
        "-T",
    ]);
    cmd.args(&session.ssh_args);
    cmd.arg(remote_cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Some(cmd)
}

/// 非交互式 SSH 探测/拉起脚本共用的用户级 `PATH` 补全片段（覆盖 `~/.local/bin`、cargo、bun、volta、npm、homebrew、nvm、fnm）。
pub(super) const REMOTE_USER_PATH_EXPORT: &str = "PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.bun/bin:$HOME/.volta/bin:$HOME/.npm-global/bin:/opt/homebrew/bin:/usr/local/bin:$PATH\"; \
for d in \"$HOME\"/.nvm/versions/node/*/bin \"$HOME\"/.fnm/node-versions/*/installation/bin; do [ -d \"$d\" ] && PATH=\"$d:$PATH\"; done; \
export PATH;";

/// 构造复合只读远端能力探测脚本（按 `AgentKind::ALL` 声明的全部 CLI 命令名与用户自定义 Agent 合法命令名自动生成）。
pub(crate) fn build_remote_probe_script(extra_bins: &[String]) -> String {
    let mut bins: Vec<&str> = Vec::new();
    for kind in AgentKind::ALL {
        for &bin in kind.binary_names() {
            if !bins.contains(&bin) {
                bins.push(bin);
            }
        }
    }
    for extra in extra_bins {
        let bin = extra.trim();
        if !bin.is_empty()
            && bin.len() <= 64
            && bin
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            && !bins.contains(&bin)
        {
            bins.push(bin);
        }
    }
    let list = bins.join(" ");
    format!(
        "sh -c '{REMOTE_USER_PATH_EXPORT} \
if command -v tinc >/dev/null 2>&1; then printf \"TINC=%s\\n\" \"$(tinc --version 2>/dev/null | head -n 1)\"; fi; \
if command -v tinc-pty >/dev/null 2>&1; then printf \"TINC_PTY=1\\n\"; fi; \
if command -v acp-tty >/dev/null 2>&1; then printf \"ACP_TTY=1\\n\"; fi; \
for c in {list}; do if command -v \"$c\" >/dev/null 2>&1; then printf \"AGENT=%s\\n\" \"$c\"; fi; done; \
true'"
    )
}

/// 清洗远端 `tinc --version` 输出中的版本号（仅保留安全 ASCII 版本段，如 `0.4.58` 或 `0.4.58-rc.1`）。
pub(crate) fn sanitize_tinc_version(raw: &str) -> Option<String> {
    // 跳过可能混入的 ANSI 控制序列，扫描包含数字和小数点的版本号 token。
    for token in raw.split_whitespace() {
        let stripped = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
        let ver = stripped
            .strip_prefix('v')
            .or_else(|| stripped.strip_prefix('V'))
            .unwrap_or(stripped);
        let (core, pre) = match ver.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (ver, None),
        };
        let mut parts = core.split('.');
        let (Some(maj), Some(min), Some(patch)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if parts.next().is_some()
            || maj.is_empty()
            || min.is_empty()
            || patch.is_empty()
            || !maj.bytes().all(|b| b.is_ascii_digit())
            || !min.bytes().all(|b| b.is_ascii_digit())
            || !patch.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        if let Some(p) = pre
            && (p.is_empty()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')))
        {
            continue;
        }
        if ver.len() <= 32 {
            return Some(ver.to_owned());
        }
    }
    None
}

/// 解析远端能力探测脚本的标准输出为 `RemoteCapabilities`（含内置与自定义 Agent 命中判定）。
pub(crate) fn parse_remote_capabilities_output(
    stdout: &str,
    custom_agents: &[CustomAgentConfig],
    now: Instant,
) -> RemoteCapabilities {
    let mut tinc_version = None;
    let mut has_tinc_pty = false;
    let mut has_acp_tty = false;
    let mut remote_agents_mask = 0u32;
    let mut detected_bins: HashSet<&str> = HashSet::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if let Some(val) = line.strip_prefix("TINC=") {
            if tinc_version.is_none() {
                tinc_version = sanitize_tinc_version(val);
            }
        } else if line == "TINC_PTY=1" {
            has_tinc_pty = true;
        } else if line == "ACP_TTY=1" {
            has_acp_tty = true;
        } else if let Some(bin) = line.strip_prefix("AGENT=") {
            let bin = bin.trim();
            if !bin.is_empty() {
                detected_bins.insert(bin);
            }
            for kind in AgentKind::ALL {
                if kind == AgentKind::DshTty {
                    continue;
                }
                if kind.binary_names().contains(&bin) {
                    remote_agents_mask |= kind.bit();
                }
            }
        }
    }
    // 远端同时有 `dsh` 与 `acp-tty` 时可安全启用 `DshTty` 标记。
    if has_acp_tty && (remote_agents_mask & AgentKind::Dsh.bit()) != 0 {
        remote_agents_mask |= AgentKind::DshTty.bit();
    }

    let mut remote_custom_agents: Vec<String> = Vec::new();
    for custom in custom_agents {
        let Some(bin) = custom.probe_binary_name() else {
            continue;
        };
        if !detected_bins.contains(bin) {
            continue;
        }
        if custom.acp && !has_acp_tty {
            continue;
        }
        if !remote_custom_agents
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&custom.name))
        {
            remote_custom_agents.push(custom.name.clone());
        }
    }

    RemoteCapabilities {
        tinc_version,
        has_tinc_pty,
        has_acp_tty,
        remote_agents_mask,
        remote_custom_agents,
        probed_at: now,
    }
}

/// 对远端 POSIX 路径做纯词法规范化（消除 `.` / `..` / 多余 `/`），保留前导 `/`。
pub(super) fn normalize_posix_path(raw: &str) -> Option<String> {
    if !raw.starts_with('/') || raw.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return None;
    }
    let mut comps: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            other => comps.push(other),
        }
    }
    if comps.is_empty() {
        Some("/".to_owned())
    } else {
        Some(format!("/{}", comps.join("/")))
    }
}

/// 将终端中识别到的远端路径（绝对路径或相对路径）结合窗格 OSC 7 `cwd` 拼接规范化为远端 POSIX 绝对路径。
pub(crate) fn resolve_remote_path(raw: &str, cwd: &[u8]) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || matches!(trimmed, "." | "..")
        || trimmed.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f)
    {
        return None;
    }
    if trimmed.starts_with('/') {
        return normalize_posix_path(trimmed);
    }
    // 相对路径必须包含路径分隔符或文件扩展名，避免将普通命令行单词误判为远端文件。
    if !trimmed.contains('/') && !trimmed.contains('.') {
        return None;
    }
    let cwd_str = std::str::from_utf8(cwd).ok()?.trim();
    if !cwd_str.starts_with('/') {
        return None;
    }
    let joined = if cwd_str.ends_with('/') {
        format!("{cwd_str}{trimmed}")
    } else {
        format!("{cwd_str}/{trimmed}")
    };
    normalize_posix_path(&joined)
}

/// 终端行内命中的远端文件路径范围与可选行列号。
pub(crate) struct RemotePathHit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) path: String,
    pub(crate) line: Option<u32>,
    pub(crate) col: Option<u32>,
}

/// 在 SSH 窗格终端行内查找光标列命中的远端文件路径（复用了共享 `terminal::locate::locations`）。
pub(crate) fn remote_path_at_col(
    line: &winc_pty::protocol::Line,
    col: usize,
    cwd: &[u8],
) -> Option<RemotePathHit> {
    for loc in terminal::locate::locations(line, true) {
        if col < loc.start || col >= loc.end {
            continue;
        }
        let Some(resolved) = resolve_remote_path(&loc.path, cwd) else {
            continue;
        };
        if resolved == "/" {
            continue;
        }
        let target_line = loc.line.and_then(|v| u32::try_from(v).ok());
        let target_col = loc.col.and_then(|v| u32::try_from(v).ok());
        return Some(RemotePathHit {
            start: loc.start,
            end: loc.end,
            path: resolved,
            line: target_line,
            col: target_col,
        });
    }
    None
}

/// 格式化远端路径标签（附带可选 `:行[:列]`）。
pub(crate) fn format_remote_label(path: &str, line: Option<u32>, col: Option<u32>) -> String {
    match (line, col) {
        (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
        (Some(l), None) => format!("{path}:{l}"),
        _ => path.to_owned(),
    }
}

/// 净化远端文件落盘本地预览的文件名：防止路径穿越，保留安全 ASCII 扩展名以供 Quick Look / 系统识别类型。
pub(crate) fn sanitize_preview_filename(host: &str, remote_path: &str) -> String {
    // 计算短稳定 FNV-1a 哈希前缀，避免不同目录同名文件互相覆盖。
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in host.as_bytes().iter().chain(b":").chain(remote_path.as_bytes()) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let prefix = format!("{:08x}", (hash >> 32) ^ (hash & 0xffff_ffff));

    let base = remote_path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_start_matches('.');
    let (raw_stem, raw_ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (base, None),
    };
    let clean_stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let stem = if clean_stem.is_empty() {
        "file"
    } else {
        clean_stem.trim_matches('_')
    };
    let stem = if stem.is_empty() { "file" } else { stem };

    let clean_ext: Option<String> = raw_ext
        .map(|e| {
            e.chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(12)
                .collect::<String>()
        })
        .filter(|e| !e.is_empty());

    match clean_ext {
        Some(ext) => format!("{prefix}-{stem}.{ext}"),
        None => format!("{prefix}-{stem}"),
    }
}

/// 在给定超时和字节上限内读取子进程 stdout/stderr 并回收子进程；超时后强杀 `kill + wait`。
enum ChildRunOutcome {
    Exited {
        success: bool,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TooLarge,
    TimedOut,
}

#[cfg(unix)]
fn run_child_with_timeout(
    mut child: Child,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> ChildRunOutcome {
    use std::os::fd::AsRawFd;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    for fd in [
        stdout_pipe.as_ref().map(AsRawFd::as_raw_fd),
        stderr_pipe.as_ref().map(AsRawFd::as_raw_fd),
    ]
    .into_iter()
    .flatten()
    {
        // SAFETY: `fd` 为刚创建的有效子进程管道描述符，仅设置 `O_NONBLOCK` 标志。
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }

    let deadline = Instant::now() + timeout;
    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut exit_status = None;

    loop {
        if let Some(out) = stdout_pipe.as_mut() {
            loop {
                match out.read(&mut chunk) {
                    Ok(0) => {
                        stdout_pipe = None;
                        break;
                    }
                    Ok(n) => {
                        if stdout_buf.len().saturating_add(n) > max_stdout_bytes {
                            let _ = child.kill();
                            let _ = child.wait();
                            return ChildRunOutcome::TooLarge;
                        }
                        stdout_buf.extend_from_slice(&chunk[..n]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        stdout_pipe = None;
                        break;
                    }
                }
            }
        }
        if let Some(err_p) = stderr_pipe.as_mut() {
            loop {
                match err_p.read(&mut chunk) {
                    Ok(0) => {
                        stderr_pipe = None;
                        break;
                    }
                    Ok(n) => {
                        // stderr 仅用于错误码诊断，限制最多保留 4 KiB。
                        let room = 4096usize.saturating_sub(stderr_buf.len());
                        if room > 0 {
                            stderr_buf.extend_from_slice(&chunk[..n.min(room)]);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        stderr_pipe = None;
                        break;
                    }
                }
            }
        }
        if exit_status.is_none()
            && let Ok(Some(st)) = child.try_wait()
        {
            exit_status = Some(st);
        }
        if exit_status.is_some() && stdout_pipe.is_none() && stderr_pipe.is_none() {
            break;
        }
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            let _ = child.kill();
            let _ = child.wait();
            return ChildRunOutcome::TimedOut;
        };
        let wait_ms = rem.as_millis().min(50) as libc::c_int;
        let mut fds = [
            libc::pollfd {
                fd: stdout_pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stderr_pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if fds[0].fd >= 0 || fds[1].fd >= 0 {
            // SAFETY: `fds` 为 2 个有效栈上 `pollfd` 结构体。
            let _ = unsafe { libc::poll(fds.as_mut_ptr(), 2, wait_ms.max(1)) };
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    ChildRunOutcome::Exited {
        success: exit_status.is_some_and(|s| s.success()),
        stdout: stdout_buf,
        stderr: stderr_buf,
    }
}

#[cfg(not(unix))]
fn run_child_with_timeout(
    mut child: Child,
    _timeout: Duration,
    max_stdout_bytes: usize,
) -> ChildRunOutcome {
    let Ok(output) = child.wait_with_output() else {
        return ChildRunOutcome::TimedOut;
    };
    if output.stdout.len() > max_stdout_bytes {
        return ChildRunOutcome::TooLarge;
    }
    ChildRunOutcome::Exited {
        success: output.status.success(),
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// 将拉取到的远端文件写入 `0700` 私有临时目录中的 `0600` 文件。
fn write_private_preview_file(host: &str, remote_path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = tinc_pty::secure_private_temp_dir("tinc-remote-preview")
        .ok_or_else(|| tr("无法创建本地预览临时目录", "Failed to create local preview temp dir").to_owned())?;
    let file_name = sanitize_preview_filename(host, remote_path);
    let path = dir.join(file_name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|e| tr_fmt!("写入本地预览文件失败：{e}", "Failed to write local preview file: {e}"))?;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        file.write_all(bytes)
            .map_err(|e| tr_fmt!("写入本地预览文件失败：{e}", "Failed to write local preview file: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, bytes)
            .map_err(|e| tr_fmt!("写入本地预览文件失败：{e}", "Failed to write local preview file: {e}"))?;
    }
    Ok(path)
}

impl TincApp {
    /// 判断指定窗格是否持有带 `ControlMaster` 复用通道的 SSH 会话。
    pub(crate) fn pane_has_ssh_control(&self, pane_id: u16) -> bool {
        self.transport_state
            .paste_state
            .pane_ssh
            .get(&pane_id)
            .is_some_and(|s| s.control_path.as_deref().is_some_and(|p| !p.is_empty()))
    }

    /// 返回指定窗格对应 SSH 主机的新鲜 `RemoteCapabilities` 快照（若已缓存且未过期）。
    pub(crate) fn remote_capabilities_for_pane(&self, pane_id: u16) -> Option<&RemoteCapabilities> {
        let host = &self.transport_state.paste_state.pane_ssh.get(&pane_id)?.display_host;
        let caps = self.runtime_caches.remote_collab.cache.get(host)?;
        caps.is_fresh(Instant::now()).then_some(caps)
    }

    /// 返回指定远端 SSH 窗格已探测到的远端 Agent 位掩码（`None` 表示尚未探测或无复用通道）。
    pub(crate) fn remote_probed_agents_mask_for_pane(&self, pane_id: u16) -> Option<u32> {
        self.remote_capabilities_for_pane(pane_id)
            .map(|c| c.remote_agents_mask)
    }

    /// 返回指定远端 SSH 窗格已探测命中的用户自定义 Agent 名称列表（`None` 表示尚未探测或无复用通道）。
    pub(crate) fn remote_probed_custom_agents_for_pane(&self, pane_id: u16) -> Option<&[String]> {
        self.remote_capabilities_for_pane(pane_id)
            .map(|c| c.remote_custom_agents.as_slice())
    }

    /// 当 SSH 窗格收到有效远端输出/CWD/标题时，按需触发一次静默后台能力探测（带 5 分钟 TTL 与在途去重）。
    pub(crate) fn maybe_probe_remote_capabilities(&mut self, pane_id: u16) {
        let Some(session) = self.transport_state.paste_state.pane_ssh.get(&pane_id).cloned() else {
            return;
        };
        if session.control_path.as_deref().is_none_or(str::is_empty) {
            return;
        }
        let host = session.display_host.clone();
        let now = Instant::now();
        if self
            .runtime_caches
            .remote_collab
            .cache
            .get(&host)
            .is_some_and(|c| c.is_fresh(now))
            || self.runtime_caches.remote_collab.in_flight.contains(&host)
        {
            return;
        }
        self.runtime_caches.remote_collab.in_flight.insert(host.clone());
        let host_rollback = host.clone();
        let tx = self.runtime_caches.remote_collab.tx.clone();
        let wake = Arc::clone(&self.window_host.wake);
        let custom_agents = self.prefs_state.prefs.custom_agents.clone();
        let extra_bins: Vec<String> = custom_agents
            .iter()
            .filter_map(|a| a.probe_binary_name().map(str::to_owned))
            .collect();
        let script = build_remote_probe_script(&extra_bins);
        if !crate::worker::run_blocking(move || {
            let caps = build_control_master_ssh_cmd(&session, &script)
                .and_then(|mut cmd| cmd.spawn().ok())
                .and_then(|child| match run_child_with_timeout(
                    child,
                    REMOTE_PROBE_TIMEOUT,
                    REMOTE_PROBE_MAX_BYTES,
                ) {
                    ChildRunOutcome::Exited {
                        success: true,
                        stdout,
                        ..
                    } => Some(parse_remote_capabilities_output(
                        &String::from_utf8_lossy(&stdout),
                        &custom_agents,
                        Instant::now(),
                    )),
                    _ => None,
                });
            let _ = tx.send(RemoteCollabEvent::Capabilities { host, caps });
            wake();
        }) {
            self.runtime_caches.remote_collab.in_flight.remove(&host_rollback);
        }
    }

    /// 触发 SSH 窗格远端文件后台拉取与本地预览（严格限制 ≤10 MiB、10 秒超时）。
    pub(crate) fn preview_remote_file(&mut self, pane_id: u16, remote_path: String) {
        let Some(session) = self.transport_state.paste_state.pane_ssh.get(&pane_id).cloned() else {
            self.show_notice_level(
                NoticeLevel::Error,
                tr("当前窗格未关联可复用的 SSH 会话", "No reusable SSH session for this pane")
                    .to_owned(),
            );
            return;
        };
        if session.control_path.as_deref().is_none_or(str::is_empty) {
            self.show_notice_level(
                NoticeLevel::Error,
                tr("当前 SSH 会话未启用复用通道，无法预览远端文件", "SSH ControlMaster is unavailable for remote preview")
                    .to_owned(),
            );
            return;
        }
        let host = session.display_host.clone();
        let key = (host.clone(), remote_path.clone());
        if !self.runtime_caches.remote_collab.preview_in_flight.insert(key.clone()) {
            return;
        }
        let tx = self.runtime_caches.remote_collab.tx.clone();
        let wake = Arc::clone(&self.window_host.wake);
        let quoted = crate::paths::shell_quote_single(&remote_path);
        let remote_cmd = format!(
            "sh -c 'p=$1; if [ ! -e \"$p\" ]; then printf \"ERR:NOT_FOUND\\n\" >&2; exit 2; fi; \
if [ ! -f \"$p\" ]; then printf \"ERR:NOT_FILE\\n\" >&2; exit 3; fi; \
sz=$(wc -c < \"$p\" 2>/dev/null | tr -d \"[:space:]\"); \
case \"$sz\" in \"\"|*[!0-9]*) printf \"ERR:STAT\\n\" >&2; exit 4;; esac; \
if [ \"$sz\" -gt {MAX_REMOTE_PREVIEW_BYTES} ]; then printf \"ERR:TOO_LARGE:%s\\n\" \"$sz\" >&2; exit 5; fi; \
exec cat -- \"$p\"' _ {quoted}"
        );
        if !crate::worker::run_blocking(move || {
            let outcome = match build_control_master_ssh_cmd(&session, &remote_cmd)
                .and_then(|mut cmd| cmd.spawn().ok())
            {
                Some(child) => match run_child_with_timeout(
                    child,
                    REMOTE_PREVIEW_TIMEOUT,
                    MAX_REMOTE_PREVIEW_BYTES,
                ) {
                    ChildRunOutcome::Exited {
                        success: true,
                        stdout,
                        ..
                    } => match write_private_preview_file(&host, &remote_path, &stdout) {
                        Ok(local_path) => RemoteCollabEvent::PreviewReady {
                            host,
                            remote_path,
                            local_path,
                        },
                        Err(reason) => RemoteCollabEvent::PreviewFailed {
                            host,
                            remote_path,
                            reason,
                        },
                    },
                    ChildRunOutcome::Exited {
                        success: false,
                        stderr,
                        ..
                    } => {
                        let err_text = String::from_utf8_lossy(&stderr);
                        let reason = if err_text.contains("ERR:NOT_FOUND") {
                            tr_fmt!("远端文件不存在：{remote_path}", "Remote file not found: {remote_path}")
                        } else if err_text.contains("ERR:NOT_FILE") {
                            tr_fmt!("仅支持预览远端普通文件：{remote_path}", "Only regular remote files can be previewed: {remote_path}")
                        } else if err_text.contains("ERR:TOO_LARGE") {
                            tr("远端文件超过 10 MiB 预览上限", "Remote file exceeds 10 MiB preview limit")
                                .to_owned()
                        } else {
                            tr_fmt!("拉取远端文件失败：{remote_path}", "Failed to fetch remote file: {remote_path}")
                        };
                        RemoteCollabEvent::PreviewFailed {
                            host,
                            remote_path,
                            reason,
                        }
                    }
                    ChildRunOutcome::TooLarge => RemoteCollabEvent::PreviewFailed {
                        host,
                        remote_path,
                        reason: tr("远端文件超过 10 MiB 预览上限", "Remote file exceeds 10 MiB preview limit")
                            .to_owned(),
                    },
                    ChildRunOutcome::TimedOut => RemoteCollabEvent::PreviewFailed {
                        host,
                        remote_path,
                        reason: tr("拉取远端文件超时（10 秒）", "Timed out fetching remote file (10s)")
                            .to_owned(),
                    },
                },
                None => RemoteCollabEvent::PreviewFailed {
                    host,
                    remote_path,
                    reason: tr("无法启动 SSH 复用通道拉取远端文件", "Failed to start SSH ControlMaster for remote preview")
                        .to_owned(),
                },
            };
            let _ = tx.send(outcome);
            wake();
        }) {
            self.runtime_caches.remote_collab.preview_in_flight.remove(&key);
        }
    }

    /// 消费后台远端协作回包（能力探测结果与远端文件预览就绪/失败事件）。
    pub(crate) fn poll_remote_collab_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.runtime_caches.remote_collab.rx.try_recv() {
            match ev {
                RemoteCollabEvent::Capabilities { host, caps } => {
                    self.runtime_caches.remote_collab.in_flight.remove(&host);
                    if let Some(c) = caps {
                        self.runtime_caches
                            .remote_collab
                            .cache
                            .insert(host.clone(), c);
                        // 同步校正该主机上所有已打开或暂存的远端 `?` 草稿目标 Agent。
                        let matching: Vec<(u16, Option<super::inline_agent::InlineAgentTarget>)> = self
                            .tabs_state
                            .agent_panel
                            .inline_agent
                            .active
                            .iter()
                            .chain(self.tabs_state.agent_panel.inline_agent.stashed.iter())
                            .filter(|p| {
                                p.is_remote
                                    && self
                                        .transport_state
                                        .paste_state
                                        .pane_ssh
                                        .get(&p.pane_id)
                                        .is_some_and(|s| s.display_host == host)
                            })
                            .map(|p| (p.pane_id, p.target_agent.clone()))
                            .collect();
                        let updates: Vec<(
                            u16,
                            Option<super::inline_agent::InlineAgentTarget>,
                            bool,
                            bool,
                        )> = matching
                            .into_iter()
                            .filter_map(|(pane_id, cur_target)| {
                                let resolved = self.resolve_inline_agent_target(
                                    pane_id,
                                    true,
                                    cur_target.as_ref(),
                                );
                                if resolved == cur_target {
                                    return None;
                                }
                                let cwd = self
                                    .pane_by_id(pane_id)
                                    .map(|t| t.cwd.clone())
                                    .unwrap_or_default();
                                let avail = self.can_toggle_continue(resolved.as_ref());
                                let default_on = self.default_continue_session(
                                    pane_id,
                                    resolved.as_ref(),
                                    &cwd,
                                );
                                Some((pane_id, resolved, avail, default_on))
                            })
                            .collect();
                        for (pane_id, resolved, avail, default_on) in updates {
                            for prompt in self
                                .tabs_state
                                .agent_panel
                                .inline_agent
                                .active
                                .iter_mut()
                                .chain(self.tabs_state.agent_panel.inline_agent.stashed.iter_mut())
                                .filter(|p| p.pane_id == pane_id)
                            {
                                prompt.target_agent = resolved.clone();
                                prompt.sync_continue_state(avail, default_on);
                            }
                        }
                        changed = true;
                    }
                }
                RemoteCollabEvent::PreviewReady {
                    host,
                    remote_path,
                    local_path,
                } => {
                    self.runtime_caches
                        .remote_collab
                        .preview_in_flight
                        .remove(&(host, remote_path));
                    #[cfg(target_os = "macos")]
                    {
                        let _ = crate::macos::quick_look_preview(std::slice::from_ref(&local_path));
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        super::links::open_paths_with_system(std::slice::from_ref(&local_path));
                        let path_disp = local_path.display();
                        self.show_notice_level(
                            NoticeLevel::Info,
                            tr_fmt!("已拉取远端预览：{path_disp}", "Remote preview ready: {path_disp}"),
                        );
                    }
                    changed = true;
                }
                RemoteCollabEvent::PreviewFailed {
                    host,
                    remote_path,
                    reason,
                } => {
                    self.runtime_caches
                        .remote_collab
                        .preview_in_flight
                        .remove(&(host, remote_path));
                    self.show_notice_level(NoticeLevel::Error, reason);
                    changed = true;
                }
                RemoteCollabEvent::DaemonForwardReady {
                    host,
                    session,
                    guard,
                    client,
                } => {
                    self.runtime_caches
                        .remote_collab
                        .daemon_forward_in_flight
                        .remove(&host);
                    let sock = guard.local_sock().to_path_buf();
                    let _ = client.send(&ToHelper::Theme(super::helper::pty_theme(
                        &self.theme_state.terminal_palette,
                    )));
                    self.runtime_caches
                        .remote_collab
                        .daemon_forwards
                        .insert(sock.clone(), guard);
                    self.transport_state
                        .daemon_pool
                        .aux_daemons
                        .insert(sock.clone(), *client);
                    let pane_id = self.alloc_pane_id();
                    self.transport_state
                        .paste_state
                        .pane_ssh
                        .insert(pane_id, session);
                    self.transport_state
                        .daemon_pool
                        .pane_routes
                        .insert(pane_id, Some(sock));
                    let size = self.default_grid_size();
                    let scrollback = self.config.terminal_scrollback.unwrap_or(SCROLLBACK);
                    let spawn_msg = ToHelper::Spawn {
                        tab: pane_id,
                        program: None,
                        args: Vec::new(),
                        login: true,
                        cwd: Vec::new(),
                        env: Vec::new(),
                        scrollback,
                        size,
                        integration: None,
                        banner: Vec::new(),
                        replay: Vec::new(),
                        record: None,
                    };
                    self.send_to_pane_transport(pane_id, &spawn_msg);
                    let mut tab = TermTab::new(pane_id, size);
                    tab.remote_target = Some(winc_backend::Target::new(host.clone()));
                    self.tabs_state.tabs.push(tab);
                    self.tabs_state.split_layouts.push(TabLayout::single(pane_id));
                    self.tabs_state.active = self.tabs_state.tabs.len() - 1;
                    self.invalidate_agent_panel_cache();
                    self.show_notice_level(
                        NoticeLevel::Info,
                        tr_fmt!(
                            "已通过远端 tinc-pty 保活打开 {host}",
                            "Opened remote tinc-pty keep-alive tab on {host}"
                        ),
                    );
                    changed = true;
                }
                RemoteCollabEvent::DaemonForwardFailed { host, reason } => {
                    self.runtime_caches
                        .remote_collab
                        .daemon_forward_in_flight
                        .remove(&host);
                    self.show_notice_level(NoticeLevel::Warning, reason);
                    changed = true;
                }
            }
        }
        changed
    }

    /// 将最新的 `remote_ipc_policy` 与 `trusted_remote_hosts` 实时同步到所有已打开 SSH 窗格的反向 IPC 代理。
    pub(crate) fn sync_remote_ipc_proxy_policies(&self) {
        if self.runtime_caches.remote_collab.pane_ipc_proxies.is_empty() {
            return;
        }
        for (&pid, proxy) in &self.runtime_caches.remote_collab.pane_ipc_proxies {
            let host = self
                .transport_state
                .paste_state
                .pane_ssh
                .get(&pid)
                .map_or("", |s| s.display_host.as_str());
            let policy = super::settings::prefs::effective_remote_ipc_policy(
                self.prefs_state.prefs.remote_ipc_policy,
                &self.prefs_state.prefs.trusted_remote_hosts,
                host,
            );
            proxy.set_policy(policy);
        }
    }

    /// 切换当前活动 SSH 远端主机的完整协作信任状态，并触发权威配置持久化与双语提示。
    pub(crate) fn toggle_trust_active_remote_host(&mut self) {
        let Some(pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            return;
        };
        let Some(host) = self
            .transport_state
            .paste_state
            .pane_ssh
            .get(&pane_id)
            .map(|s| s.display_host.clone())
        else {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("当前窗格不是 SSH 远端会话", "Current pane is not an SSH session").to_owned(),
            );
            return;
        };
        let list = &mut self.prefs_state.prefs.trusted_remote_hosts;
        let now_trusted = if let Some(pos) = list.iter().position(|h| h.eq_ignore_ascii_case(&host)) {
            list.remove(pos);
            false
        } else {
            list.push(host.clone());
            true
        };
        self.sync_remote_ipc_proxy_policies();
        self.notify_settings_changed();
        let msg = if now_trusted {
            tr_fmt!(
                "已信任远端主机 {host}（完整 IPC 协作已立即生效）",
                "Trusted remote host {host} (full IPC collaboration active immediately)"
            )
        } else {
            tr_fmt!(
                "已取消信任远端主机 {host}（已立即恢复受限协作策略）",
                "Untrusted remote host {host} (reverted to scoped IPC policy immediately)"
            )
        };
        self.show_notice_level(NoticeLevel::Info, msg);
    }

    /// 基于当前活动 SSH 窗格拉起远端 `tinc-pty --daemon` 正向转发并新建原生保活标签。
    pub(crate) fn open_remote_daemon_keep_alive_tab(&mut self) {
        let Some(pane_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) else {
            return;
        };
        let Some(session) = self.transport_state.paste_state.pane_ssh.get(&pane_id).cloned() else {
            self.show_notice_level(
                NoticeLevel::Info,
                tr("当前窗格不是 SSH 远端会话", "Current pane is not an SSH session").to_owned(),
            );
            return;
        };
        let host = session.display_host.clone();
        if !self
            .runtime_caches
            .remote_collab
            .daemon_forward_in_flight
            .insert(host.clone())
        {
            return;
        }
        let host_rollback = host.clone();
        let tx = self.runtime_caches.remote_collab.tx.clone();
        let wake = Arc::clone(&self.window_host.wake);
        let client_wake: tinc_pty::client::WakeFn = Arc::clone(&self.window_host.wake);
        if !crate::worker::run_blocking(move || {
            let ev = match daemon_fwd::start_remote_daemon_forward(&session, client_wake) {
                Ok((guard, client)) => RemoteCollabEvent::DaemonForwardReady {
                    host,
                    session,
                    guard,
                    client: Box::new(client),
                },
                Err(reason) => RemoteCollabEvent::DaemonForwardFailed { host, reason },
            };
            let _ = tx.send(ev);
            wake();
        }) {
            self.runtime_caches
                .remote_collab
                .daemon_forward_in_flight
                .remove(&host_rollback);
        }
    }

    /// 窗格关闭或剥离时释放对应的远端反向 IPC 代理与无引用正向转发守卫。
    pub(crate) fn release_remote_pane_resources(&mut self, pane_id: u16) {
        self.runtime_caches
            .remote_collab
            .pane_ipc_proxies
            .remove(&pane_id);
        let orphan_socks: Vec<PathBuf> = self
            .runtime_caches
            .remote_collab
            .daemon_forwards
            .keys()
            .filter(|sock| {
                !self
                    .transport_state
                    .daemon_pool
                    .pane_routes
                    .iter()
                    .any(|(&pid, route)| pid != pane_id && route.as_ref() == Some(*sock))
            })
            .cloned()
            .collect();
        for sock in orphan_socks {
            self.runtime_caches
                .remote_collab
                .daemon_forwards
                .remove(&sock);
            self.transport_state
                .daemon_pool
                .aux_daemons
                .remove(&sock);
        }
    }

    /// 构造远端路径 `LinkTarget`（供 `links.rs` 悬停与 Hint 模式复用）。
    pub(crate) fn remote_link_target(
        pane_id: u16,
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    ) -> LinkTarget {
        LinkTarget::RemotePath {
            pane_id,
            path,
            line,
            col,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_capabilities_handles_full_partial_and_malformed_output() {
        let now = Instant::now();
        let full = "\
TINC=tinc 0.4.58 (abc1234)\n\
TINC_PTY=1\n\
ACP_TTY=1\n\
AGENT=claude\n\
AGENT=codex\n\
AGENT=gemini\n\
AGENT=kiro-cli\n\
AGENT=dsh\n";
        let caps = parse_remote_capabilities_output(full, &[], now);
        assert_eq!(caps.tinc_version.as_deref(), Some("0.4.58"));
        assert!(caps.has_tinc_pty);
        assert!(caps.has_acp_tty);
        assert_ne!(caps.remote_agents_mask & AgentKind::Claude.bit(), 0);
        assert_ne!(caps.remote_agents_mask & AgentKind::Codex.bit(), 0);
        assert_ne!(caps.remote_agents_mask & AgentKind::Agy.bit(), 0);
        assert_ne!(caps.remote_agents_mask & AgentKind::Kiro.bit(), 0);
        assert_ne!(caps.remote_agents_mask & AgentKind::Dsh.bit(), 0);
        assert_ne!(caps.remote_agents_mask & AgentKind::DshTty.bit(), 0);
        assert!(caps.has_any());
        let tip = caps.tooltip_summary().expect("tooltip summary");
        assert!(tip.contains("0.4.58"));
        assert!(tip.contains("tinc-pty"));
        assert!(tip.contains("acp-tty"));
        assert!(tip.contains("+"));

        let partial = "AGENT=opencode\nAGENT=unknown-cli\nTINC=invalid-version\n";
        let caps_p = parse_remote_capabilities_output(partial, &[], now);
        assert_eq!(caps_p.tinc_version, None);
        assert!(!caps_p.has_tinc_pty);
        assert!(!caps_p.has_acp_tty);
        assert_eq!(caps_p.remote_agents_mask, AgentKind::OpenCode.bit());

        let empty = parse_remote_capabilities_output("noise\n\n", &[], now);
        assert!(!empty.has_any());
        assert_eq!(empty.tooltip_summary(), None);
    }

    #[test]
    fn sanitize_tinc_version_extracts_clean_semver_only() {
        assert_eq!(sanitize_tinc_version("tinc 0.4.58"), Some("0.4.58".to_owned()));
        assert_eq!(sanitize_tinc_version("Tinc v0.5.0-rc.1"), Some("0.5.0-rc.1".to_owned()));
        assert_eq!(sanitize_tinc_version("not a version"), None);
        assert_eq!(sanitize_tinc_version("1.2"), None);
        assert_eq!(sanitize_tinc_version("0.4.58;rm -rf /"), None);
    }

    #[test]
    fn resolve_remote_path_handles_absolute_relative_and_normalization() {
        assert_eq!(
            resolve_remote_path("/srv/app/../app/src/main.rs", b"/home/alice"),
            Some("/srv/app/src/main.rs".to_owned())
        );
        assert_eq!(
            resolve_remote_path("src/main.rs", b"/srv/app"),
            Some("/srv/app/src/main.rs".to_owned())
        );
        assert_eq!(
            resolve_remote_path("./chart.png", b"/tmp/"),
            Some("/tmp/chart.png".to_owned())
        );
        assert_eq!(resolve_remote_path("plainword", b"/srv/app"), None);
        assert_eq!(resolve_remote_path("https://example.com/a", b"/srv/app"), None);
        assert_eq!(resolve_remote_path("src/main.rs", b""), None);
        assert_eq!(resolve_remote_path("/tmp/bad\0path", b"/tmp"), None);
    }

    #[test]
    fn sanitize_preview_filename_preserves_extension_and_blocks_traversal() {
        let name = sanitize_preview_filename("prod-box", "/srv/app/src/main.rs");
        assert!(name.ends_with("-main.rs"));
        assert!(!name.contains('/'));

        let img = sanitize_preview_filename("prod-box", "/tmp/my chart (1).png");
        assert!(img.ends_with(".png"));
        assert!(!img.contains(' '));

        let weird = sanitize_preview_filename("host", "/../../../.hidden");
        assert!(!weird.contains(".."));
        assert!(!weird.contains('/'));
        assert!(weird.ends_with("-hidden"));

        // 不同路径同名文件哈希前缀不同，互不覆盖。
        let a = sanitize_preview_filename("host", "/a/README.md");
        let b = sanitize_preview_filename("host", "/b/README.md");
        assert_ne!(a, b);
    }

    #[test]
    fn effective_remote_ipc_policy_and_prefs_roundtrip() {
        use crate::app::settings::prefs::{
            RemoteIpcPolicy, TincPrefs, effective_remote_ipc_policy,
        };

        let trusted = vec!["prod-box".to_owned(), "dev.internal".to_owned()];
        assert_eq!(
            effective_remote_ipc_policy(RemoteIpcPolicy::ReadAndNotify, &trusted, "PROD-BOX"),
            RemoteIpcPolicy::Full
        );
        assert_eq!(
            effective_remote_ipc_policy(RemoteIpcPolicy::Off, &trusted, "dev.internal"),
            RemoteIpcPolicy::Full
        );
        assert_eq!(
            effective_remote_ipc_policy(RemoteIpcPolicy::ReadAndNotify, &trusted, "other"),
            RemoteIpcPolicy::ReadAndNotify
        );
        assert_eq!(
            effective_remote_ipc_policy(RemoteIpcPolicy::Off, &trusted, "other"),
            RemoteIpcPolicy::Off
        );

        let mut prefs = TincPrefs::default();
        prefs.remote_ipc_policy = RemoteIpcPolicy::Off;
        prefs.trusted_remote_hosts = trusted.clone();
        let json = prefs.to_json_string();
        let parsed = TincPrefs::from_json_str(&json);
        assert_eq!(parsed.remote_ipc_policy, RemoteIpcPolicy::Off);
        assert_eq!(parsed.trusted_remote_hosts, trusted);
    }

    #[test]
    fn ssh_args_with_reverse_ipc_prepends_unlink_and_forward_spec() {
        let mut args = vec!["-p".to_owned(), "2222".to_owned(), "prod".to_owned()];
        crate::app::paste::ssh_args_with_reverse_ipc(
            &mut args,
            "/tmp/tinc-remote-1-1.sock",
            std::path::Path::new("/tmp/tinc-remote-ipc-1000/proxy-1-1.sock"),
        );
        assert_eq!(
            &args[..8],
            &[
                "-o",
                "StreamLocalBindUnlink=yes",
                "-o",
                "SetEnv=TINC_SOCKET=/tmp/tinc-remote-1-1.sock",
                "-o",
                "SetEnv=TERM_PROGRAM=tinc",
                "-R",
                "/tmp/tinc-remote-1-1.sock:/tmp/tinc-remote-ipc-1000/proxy-1-1.sock",
            ]
        );
        assert_eq!(args.last().map(String::as_str), Some("prod"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_probe_script_exits_zero_even_when_last_agent_is_missing() {
        let extra = vec!["forge".to_owned(), "nonexistent-custom-agent-xyz".to_owned()];
        let script = build_remote_probe_script(&extra);
        assert!(script.contains("forge"));
        assert!(script.contains("nonexistent-custom-agent-xyz"));
        // 以空 PATH 运行整个探测脚本，模拟远端未安装末尾 Agent 甚至未安装任何 Agent 的场景：
        // 脚本必须稳定返回退出码 0，不能因 `for` 循环末项缺失导致整次探测被丢弃。
        let out = Command::new("sh")
            .arg("-c")
            .arg(&script)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/nonexistent-tinc-probe-home")
            .output()
            .expect("run remote probe script");
        assert!(
            out.status.success(),
            "probe script must exit 0 even when agents are missing, status={:?}, stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn parse_remote_capabilities_matches_custom_agents_and_enforces_acp_tty() {
        let now = Instant::now();
        let custom = vec![
            CustomAgentConfig {
                name: "Forge".to_owned(),
                command: "/usr/local/bin/forge --tui".to_owned(),
                inline_args: "-p".to_owned(),
                acp: false,
            },
            CustomAgentConfig {
                name: "MyAcp".to_owned(),
                command: "my-acp --stdio".to_owned(),
                inline_args: String::new(),
                acp: true,
            },
        ];

        // 远端无 `acp-tty` 时，仅命中普通自定义 CLI Agent，过滤依赖 `acp-tty` 的 ACP Agent。
        let without_acp = "AGENT=forge\nAGENT=my-acp\n";
        let caps_no_acp = parse_remote_capabilities_output(without_acp, &custom, now);
        assert_eq!(caps_no_acp.remote_custom_agents, vec!["Forge".to_owned()]);
        assert!(caps_no_acp.has_any());
        let tip = caps_no_acp.tooltip_summary().expect("tooltip with custom agent");
        assert!(tip.contains("Forge"));
        assert!(!tip.contains("MyAcp"));

        // 远端具备 `acp-tty` 时，普通自定义 CLI 与 ACP 自定义 Agent 均命中。
        let with_acp = "ACP_TTY=1\nAGENT=forge\nAGENT=my-acp\n";
        let caps_with_acp = parse_remote_capabilities_output(with_acp, &custom, now);
        assert_eq!(
            caps_with_acp.remote_custom_agents,
            vec!["Forge".to_owned(), "MyAcp".to_owned()]
        );
        let tip2 = caps_with_acp.tooltip_summary().expect("tooltip with both");
        assert!(tip2.contains("Forge"));
        assert!(tip2.contains("MyAcp"));
    }
}
