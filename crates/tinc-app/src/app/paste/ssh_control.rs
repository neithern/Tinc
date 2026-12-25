//! SSH `ControlMaster` 参数与 socket 清理辅助；从 `paste.rs` 拆出。

use super::*;

/// 记录本进程生命周期内是否实际创建过批量上传临时 `ControlMaster`（无创建时退出 0 开销跳过目录扫描与外部 `ssh` 调用）。
#[cfg(unix)]
static HAD_BATCH_SSH_CONTROL: AtomicBool = AtomicBool::new(false);

/// 为 Tinc 发起的 `ssh` 参数注入 OpenSSH `ControlMaster` 复用选项与 `COLORTERM=truecolor` 真彩色声明，
/// 返回 `(实际启动参数, ControlPath)`。
///
/// 显式设置 `ControlPersist=no`，避免 `exit` 退出 SSH 后 OpenSSH 派生常驻后台 `[mux]` 子进程，
/// 导致应用关闭后 macOS Dock 仍因 `LaunchServices` 关联子进程显示「正在后台运行」。
/// 若用户未显式传入 `COLORTERM`，自动通过 `SetEnv=COLORTERM=truecolor` 避免远端 `tmux` 与 CLI 退化为 16/256 色。
pub(crate) fn ssh_args_with_control(base_args: &[String]) -> (Vec<String>, Option<String>) {
    let has_colorterm = base_args.iter().any(|a| a.contains("COLORTERM"));
    #[cfg(unix)]
    if let Some(dir) = crate::paths::ssh_control_dir() {
        let control_path = format!("{}/%C", dir.to_string_lossy());
        let mut full = Vec::with_capacity(base_args.len() + 8);
        full.push("-o".to_owned());
        full.push("ControlMaster=auto".to_owned());
        full.push("-o".to_owned());
        full.push(format!("ControlPath={control_path}"));
        full.push("-o".to_owned());
        full.push("ControlPersist=no".to_owned());
        if !has_colorterm {
            full.push("-o".to_owned());
            full.push("SetEnv=COLORTERM=truecolor".to_owned());
        }
        full.extend(base_args.iter().cloned());
        return (full, Some(control_path));
    }
    if !has_colorterm {
        let mut full = Vec::with_capacity(base_args.len() + 2);
        full.push("-o".to_owned());
        full.push("SetEnv=COLORTERM=truecolor".to_owned());
        full.extend(base_args.iter().cloned());
        return (full, None);
    }
    (base_args.to_vec(), None)
}

/// 在 `ssh` 启动参数前部注入反向 Unix Socket 转发选项（`-o StreamLocalBindUnlink=yes -R <remote>:<local>`）
/// 并通过 `SetEnv` 透传 `TINC_SOCKET` / `TERM_PROGRAM=tinc`，供受限远端通过本地代理访问 `$TINC_SOCKET`。
pub(crate) fn ssh_args_with_reverse_ipc(
    launch_args: &mut Vec<String>,
    remote_sock: &str,
    local_proxy_sock: &Path,
) {
    let prefix = [
        "-o".to_owned(),
        "StreamLocalBindUnlink=yes".to_owned(),
        "-o".to_owned(),
        format!("SetEnv=TINC_SOCKET={remote_sock}"),
        "-o".to_owned(),
        "SetEnv=TERM_PROGRAM=tinc".to_owned(),
        "-R".to_owned(),
        format!("{remote_sock}:{}", local_proxy_sock.to_string_lossy()),
    ];
    launch_args.splice(0..0, prefix);
}

/// 关闭指定 OpenSSH `ControlPath` 复用主进程并清理残留套接字（套接字不存在时直接跳过）。
#[cfg(unix)]
fn close_ssh_control_socket(socket_path: &Path) {
    if !socket_path.exists() {
        return;
    }
    let Some(path_str) = socket_path.to_str() else {
        return;
    };
    let ok = Command::new("ssh")
        .args(["-O", "exit", "-o", &format!("ControlPath={path_str}"), "_"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = std::fs::remove_file(socket_path);
    }
}

/// 退出应用时仅清理本进程批量上传产生的临时 `b-*` OpenSSH 复用套接字，
/// 避免误杀 `LocalKeepAlive` 保活中的活跃 SSH 终端（后者已通过 `ControlPersist=no` 确保退出即灭）。
pub(crate) fn close_ssh_control_masters() {
    #[cfg(unix)]
    {
        if !HAD_BATCH_SSH_CONTROL.swap(false, Ordering::AcqRel) {
            return;
        }
        use std::os::unix::fs::FileTypeExt as _;
        let dir = crate::paths::ssh_control_dir_path();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let prefix = format!("b-{}-", std::process::id());
        for entry in entries.flatten() {
            let is_batch = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix));
            if is_batch && entry.file_type().is_ok_and(|ft| ft.is_socket()) {
                close_ssh_control_socket(&entry.path());
            }
        }
    }
}

/// 启动期后台清理上次崩溃或异常断连残留的已死 SSH `ControlMaster` 套接字（无需派生外部 `ssh` 子进程）。
pub(crate) fn sweep_stale_ssh_control_sockets() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        use std::os::unix::net::UnixStream;

        let dir = crate::paths::ssh_control_dir_path();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ft| ft.is_socket()) {
                continue;
            }
            let path = entry.path();
            if let Err(err) = UnixStream::connect(&path)
                && matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                )
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// 批量上传临时 `ControlMaster` 守卫：上传结束、取消或失败时立即关闭后台 `[mux]` 进程。
#[cfg(unix)]
pub(super) struct BatchControlGuard(pub(super) Option<PathBuf>);

#[cfg(unix)]
impl BatchControlGuard {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        if path.is_some() {
            HAD_BATCH_SSH_CONTROL.store(true, Ordering::Release);
        }
        Self(path)
    }
}

#[cfg(unix)]
impl Drop for BatchControlGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            close_ssh_control_socket(&path);
        }
    }
}
