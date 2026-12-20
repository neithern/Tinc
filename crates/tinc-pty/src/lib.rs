//! Tinc 零 GUI 终端辅助进程与本地后台保活守护进程库（`tinc-pty`）。
//!
//! 提供 Unix Domain Socket 协议信封（[`protocol`]）、事件驱动客户端（[`client`]）
//! 以及单线程 `poll()` 后台守护进程服务端（[`server`]），不依赖任何 GUI 框架。

#![allow(missing_docs, clippy::missing_errors_doc)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub mod client;
pub mod md_filter;
pub mod protocol;
pub mod server;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// 返回当前用户的稳定标识（优先读取 `$HOME` 目录的 Unix uid）。
#[cfg(unix)]
pub fn current_user_tag() -> String {
    use std::os::unix::fs::MetadataExt;
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(meta) = std::fs::metadata(home)
    {
        return meta.uid().to_string();
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_owned())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect()
}

/// 返回当前用户私有的临时子目录（`0700` 权限且校验非符号链接），消除共享临时目录的竞态窗口。
#[cfg(unix)]
pub fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let user = current_user_tag();
    let dir = std::env::temp_dir().join(format!("{prefix}-{user}"));
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
        }
        Err(_) => {
            std::fs::create_dir_all(&dir).ok()?;
        }
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() || (meta.mode() & 0o077) != 0 {
        return None;
    }
    Some(dir)
}

/// 原子写入文本文件：先在同目录创建唯一临时文件落盘，再 `rename` 覆盖目标。
#[cfg(unix)]
pub fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
    write_atomic_bytes(path, content.as_bytes(), private)
}

/// 原子写入任意字节文件：确保父目录存在 → 同目录唯一临时文件 → `rename` 覆盖目标。
#[cfg(unix)]
pub fn write_atomic_bytes(
    path: &Path,
    content: &[u8],
    private: bool,
) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let mut attempt = 0u32;
    let (temp, mut file) = loop {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!(".{name}.{pid}.{seq}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if private {
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };
    if let Err(err) = file.write_all(content).and_then(|()| {
        // 部分网络/虚拟卷不支持完整 fsync，出错时忽略以避免阻断保存。
        let _ = file.sync_data();
        file.flush()
    }) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    drop(file);
    if let Err(err) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}
