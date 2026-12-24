//! SSH 原生远端 `tinc-pty --daemon` 正向转发保活（复用 v4 协议）。
//!
//! 通过已建立的 OpenSSH `ControlMaster` 发现或拉起远端 `tinc-pty --daemon`，再以
//! `ssh -N -o ExitOnForwardFailure=yes -L <local_fwd_sock>:<remote_daemon_sock>` 建立本地 Unix
//! Socket 转发，交给现有 `DaemonClient` + `PtyTransport::Daemon` 链路原生管理，实现断线可重连保活。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tinc_pty::client::{DaemonClient, WakeFn};
use tinc_pty::protocol::PROTOCOL_VERSION;

use crate::app::paste::SshSession;
use crate::i18n::{tr, tr_fmt};

use super::{
    ChildRunOutcome, build_control_master_ssh_cmd, normalize_posix_path, run_child_with_timeout,
};

static NEXT_FWD_SEQ: AtomicU64 = AtomicU64::new(1);

const REMOTE_DAEMON_DISCOVER_TIMEOUT: Duration = Duration::from_secs(6);
const REMOTE_DAEMON_DISCOVER_MAX_BYTES: usize = 16 * 1024;
const FORWARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// 本地 SSH 正向转发子进程与转发套接字守卫：`Drop` 时立即 `kill + wait` 回收 `ssh -N` 并删除本地 Socket。
pub(crate) struct RemoteDaemonForwardGuard {
    local_sock: PathBuf,
    child: Option<Child>,
}

impl RemoteDaemonForwardGuard {
    /// 构造 `ssh -N -L` 正向转发参数（强制 `ExitOnForwardFailure=yes`、`BatchMode=yes`、`ControlMaster=no`）。
    pub(crate) fn build_forward_args(
        control_path: &str,
        local_sock: &Path,
        remote_sock: &str,
        ssh_args: &[String],
    ) -> Vec<String> {
        let mut args = Vec::with_capacity(ssh_args.len() + 13);
        args.push("-N".to_owned());
        args.push("-o".to_owned());
        args.push("ExitOnForwardFailure=yes".to_owned());
        args.push("-o".to_owned());
        args.push("BatchMode=yes".to_owned());
        args.push("-o".to_owned());
        args.push("ControlMaster=no".to_owned());
        args.push("-o".to_owned());
        args.push(format!("ControlPath={control_path}"));
        args.push("-o".to_owned());
        args.push("ConnectTimeout=5".to_owned());
        args.push("-L".to_owned());
        args.push(format!("{}:{remote_sock}", local_sock.to_string_lossy()));
        args.extend(ssh_args.iter().cloned());
        args
    }

    /// 拉起后台 `ssh -N -L` 转发子进程。
    pub(crate) fn spawn(session: &SshSession, remote_sock: &str) -> Result<Self, String> {
        let cp = session
            .control_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                tr("当前 SSH 会话未启用复用通道", "SSH ControlMaster is unavailable").to_owned()
            })?;
        let dir = tinc_pty::secure_private_temp_dir("tinc-remote-pty").ok_or_else(|| {
            tr("无法创建远端转发临时目录", "Failed to create remote forward temp dir").to_owned()
        })?;
        let pid = std::process::id();
        let seq = NEXT_FWD_SEQ.fetch_add(1, Ordering::Relaxed);
        let local_sock = dir.join(format!("fwd-{pid}-{seq}.sock"));
        let _ = std::fs::remove_file(&local_sock);

        let args = Self::build_forward_args(cp, &local_sock, remote_sock, &session.ssh_args);
        let child = Command::new("ssh")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| tr_fmt!("启动 SSH 转发失败：{e}", "Failed to start SSH forward: {e}"))?;
        Ok(Self {
            local_sock,
            child: Some(child),
        })
    }

    /// 本地转发 Unix Socket 路径。
    pub(crate) fn local_sock(&self) -> &Path {
        &self.local_sock
    }

    fn try_wait_exited(&mut self) -> bool {
        self.child
            .as_mut()
            .and_then(|c| c.try_wait().ok())
            .is_some_and(|st| st.is_some())
    }
}

impl Drop for RemoteDaemonForwardGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&self.local_sock);
    }
}

/// 构造远端发现或拉起 `tinc-pty --daemon` 并输出 `SOCK=<active-v4.path>` 的只读检查/启动脚本。
pub(crate) fn build_remote_daemon_discover_script() -> String {
    let ver = PROTOCOL_VERSION;
    let path_export = super::REMOTE_USER_PATH_EXPORT;
    format!(
        "sh -c '{path_export} \
if ! command -v tinc-pty >/dev/null 2>&1; then printf \"ERR:NO_BIN\\n\" >&2; exit 2; fi; \
ptr=\"${{TMPDIR:-/tmp}}/tinc-pty-$(id -u)/active-v{ver}.path\"; \
sock=$(cat \"$ptr\" 2>/dev/null | tr -d \"\\r\\n\"); \
if [ -z \"$sock\" ] || [ ! -S \"$sock\" ]; then \
  tinc-pty --daemon >/dev/null 2>&1 </dev/null & \
  i=0; while [ $i -lt 40 ]; do \
    sock=$(cat \"$ptr\" 2>/dev/null | tr -d \"\\r\\n\"); \
    if [ -n \"$sock\" ] && [ -S \"$sock\" ]; then break; fi; \
    sleep 0.05; i=$((i+1)); \
  done; \
fi; \
if [ -n \"$sock\" ] && [ -S \"$sock\" ]; then printf \"SOCK=%s\\n\" \"$sock\"; else printf \"ERR:NO_SOCK\\n\" >&2; exit 3; fi'"
    )
}

/// 解析远端守护进程发现脚本输出中的 `SOCK=<path>`。
pub(crate) fn parse_remote_daemon_socket(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        if let Some(raw) = line.trim().strip_prefix("SOCK=") {
            return normalize_posix_path(raw.trim());
        }
    }
    None
}

/// 通过已建立的 `ControlMaster` 在远端发现或拉起 `tinc-pty --daemon`，建立本地转发并完成 `Hello` 握手。
pub(crate) fn start_remote_daemon_forward(
    session: &SshSession,
    wake: WakeFn,
) -> Result<(RemoteDaemonForwardGuard, DaemonClient), String> {
    let script = build_remote_daemon_discover_script();
    let mut cmd = build_control_master_ssh_cmd(session, &script).ok_or_else(|| {
        tr("当前 SSH 会话未启用复用通道", "SSH ControlMaster is unavailable").to_owned()
    })?;
    let child = cmd
        .spawn()
        .map_err(|e| tr_fmt!("启动远端探测失败：{e}", "Failed to spawn remote probe: {e}"))?;
    let remote_sock = match run_child_with_timeout(
        child,
        REMOTE_DAEMON_DISCOVER_TIMEOUT,
        REMOTE_DAEMON_DISCOVER_MAX_BYTES,
    ) {
        ChildRunOutcome::Exited {
            success: true,
            stdout,
            ..
        } => parse_remote_daemon_socket(&String::from_utf8_lossy(&stdout)).ok_or_else(|| {
            tr(
                "未获取到远端 tinc-pty 守护进程路径",
                "Failed to resolve remote tinc-pty daemon socket",
            )
            .to_owned()
        })?,
        ChildRunOutcome::Exited { stderr, .. } => {
            let err_text = String::from_utf8_lossy(&stderr);
            return Err(if err_text.contains("ERR:NO_BIN") {
                tr(
                    "远端主机未安装 tinc-pty，无法开启远端保活",
                    "tinc-pty is not installed on the remote host",
                )
                .to_owned()
            } else {
                tr(
                    "远端 tinc-pty 守护进程启动失败",
                    "Failed to start remote tinc-pty daemon",
                )
                .to_owned()
            });
        }
        ChildRunOutcome::TimedOut | ChildRunOutcome::TooLarge => {
            return Err(tr(
                "拉起远端 tinc-pty 守护进程超时",
                "Timed out starting remote tinc-pty daemon",
            )
            .to_owned());
        }
    };

    let mut guard = RemoteDaemonForwardGuard::spawn(session, &remote_sock)?;
    let deadline = Instant::now() + FORWARD_CONNECT_TIMEOUT;
    while Instant::now() < deadline {
        if guard.try_wait_exited() {
            return Err(tr(
                "SSH 正向转发进程提前退出",
                "SSH forward process exited unexpectedly",
            )
            .to_owned());
        }
        if guard.local_sock().exists()
            && let Ok(client) =
                DaemonClient::connect_socket_with_wake(guard.local_sock(), Some(wake.clone()))
            && client.hello(Duration::from_millis(600)).is_ok()
        {
            return Ok((guard, client));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(tr(
        "等待远端 tinc-pty 转发握手超时",
        "Timed out waiting for remote tinc-pty forward handshake",
    )
    .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_forward_args_includes_safety_options_and_socket_mapping() {
        let local = Path::new("/tmp/tinc-remote-pty-1000/fwd-1-1.sock");
        let remote = "/tmp/tinc-pty-1000/daemon-v4-42.sock";
        let args = RemoteDaemonForwardGuard::build_forward_args(
            "/tmp/tinc-ssh/%C",
            local,
            remote,
            &["-p".to_owned(), "2222".to_owned(), "prod".to_owned()],
        );
        assert_eq!(args[0], "-N");
        assert!(args.contains(&"ExitOnForwardFailure=yes".to_owned()));
        assert!(args.contains(&"BatchMode=yes".to_owned()));
        assert!(args.contains(&"ControlMaster=no".to_owned()));
        assert!(args.contains(&"ControlPath=/tmp/tinc-ssh/%C".to_owned()));
        assert!(args.contains(&format!("{}:{remote}", local.display())));
        assert_eq!(args.last().map(String::as_str), Some("prod"));
    }

    #[test]
    fn parse_remote_daemon_socket_validates_posix_path() {
        assert_eq!(
            parse_remote_daemon_socket("noise\nSOCK=/tmp/tinc-pty-1000/daemon-v4-99.sock\n"),
            Some("/tmp/tinc-pty-1000/daemon-v4-99.sock".to_owned())
        );
        assert_eq!(parse_remote_daemon_socket("SOCK=relative/path.sock"), None);
        assert_eq!(parse_remote_daemon_socket(""), None);
    }

    #[test]
    fn forward_guard_drop_cleans_up_socket_file() {
        let sock = std::env::temp_dir().join(format!(
            "tinc-fwd-guard-cleanup-{}.sock",
            std::process::id()
        ));
        std::fs::write(&sock, b"").unwrap();
        assert!(sock.exists());
        {
            let _guard = RemoteDaemonForwardGuard {
                local_sock: sock.clone(),
                child: None,
            };
        }
        assert!(!sock.exists());
    }
}
