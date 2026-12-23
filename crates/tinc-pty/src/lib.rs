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

/// 在指定路径创建/校验当前用户私有的目录（`0700`、非符号链接、属主匹配、不放宽已有权限）。
///
/// 已存在但不满足条件的目录直接拒绝复用，避免共享临时目录中的预创建目录/符号链接劫持。
#[cfg(unix)]
pub fn secure_private_dir(dir: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    let expected_uid = current_user_tag().parse::<u32>().ok();
    let is_private = || {
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() || (meta.mode() & 0o077) != 0 {
            return None;
        }
        if expected_uid.is_some_and(|uid| meta.uid() != uid) {
            return None;
        }
        Some(dir.to_path_buf())
    };
    if let Some(dir) = is_private() {
        return Some(dir);
    }
    if std::fs::symlink_metadata(dir).is_ok() {
        return None;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    is_private()
}

/// 返回当前用户私有的临时子目录（`0700` 权限且校验非符号链接/属主），消除共享临时目录的竞态窗口。
#[cfg(unix)]
pub fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
    let user = current_user_tag();
    let dir = std::env::temp_dir().join(format!("{prefix}-{user}"));
    secure_private_dir(&dir)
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

#[cfg(all(test, unix))]
mod private_dir_tests {
    use super::secure_private_dir;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn secure_private_dir_creates_0700_and_rejects_symlinks() {
        let base = std::env::temp_dir().join(format!("tinc-private-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("ok");
        let secured = secure_private_dir(&dir).expect("create private dir");
        assert_eq!(secured, dir);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(secure_private_dir(&dir).is_some(), "existing valid dir is reusable");

        let link = base.join("link");
        symlink(&dir, &link).unwrap();
        assert!(secure_private_dir(&link).is_none(), "symlink must be rejected");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_file(&link);
    }
}
