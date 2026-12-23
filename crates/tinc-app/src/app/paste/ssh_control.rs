//! SSH `ControlMaster` 参数与 socket 清理辅助；从 `paste.rs` 拆出。

use super::*;

/// 为 Tinc 发起的 `ssh` 参数注入 OpenSSH `ControlMaster` 复用选项，返回 `(实际启动参数, ControlPath)`。
///
/// 显式设置 `ControlPersist=no`，避免 `exit` 退出 SSH 后 OpenSSH 派生常驻后台 `[mux]` 子进程，
/// 导致应用关闭后 macOS Dock 仍因 `LaunchServices` 关联子进程显示「正在后台运行」。
pub(crate) fn ssh_args_with_control(base_args: &[String]) -> (Vec<String>, Option<String>) {
    #[cfg(unix)]
    if let Some(dir) = crate::paths::ssh_control_dir() {
        let control_path = format!("{}/%C", dir.to_string_lossy());
        let mut full = Vec::with_capacity(base_args.len() + 6);
        full.push("-o".to_owned());
        full.push("ControlMaster=auto".to_owned());
        full.push("-o".to_owned());
        full.push(format!("ControlPath={control_path}"));
        full.push("-o".to_owned());
        full.push("ControlPersist=no".to_owned());
        full.extend(base_args.iter().cloned());
        return (full, Some(control_path));
    }
    (base_args.to_vec(), None)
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

/// 退出应用时仅清理 Tinc 批量上传产生的临时 `b-*` OpenSSH 复用套接字，
/// 避免误杀 `LocalKeepAlive` 保活中的活跃 SSH 终端（后者已通过 `ControlPersist=no` 确保退出即灭）。
pub(crate) fn close_ssh_control_masters() {
    #[cfg(unix)]
    {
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

/// 批量上传临时 `ControlMaster` 守卫：上传结束、取消或失败时立即关闭后台 `[mux]` 进程。
#[cfg(unix)]
pub(super) struct BatchControlGuard(pub(super) Option<PathBuf>);

#[cfg(unix)]
impl Drop for BatchControlGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            close_ssh_control_socket(&path);
        }
    }
}
