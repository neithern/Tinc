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

/// 返回当前用户的稳定标识：Unix 下为进程有效 uid 的十进制字符串。
///
/// 不读取 `$HOME`、`$USER` 等可由调用环境改写的变量：这些值可以被伪造为任意属主标签，
/// 用于构造或校验私有临时目录时会接受攻击者预创建的目录。`HOME` 不可用时也不退化为
/// 共享的 `USER` 名称；身份始终以进程真实 euid 为准。
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn current_user_tag() -> String {
    // SAFETY: `geteuid` 无参数、无失败分支且不会修改进程状态。
    unsafe { libc::geteuid() }.to_string()
}

/// 返回当前进程的有效 uid（私有目录属主判定以真实身份为准）。
#[cfg(unix)]
#[allow(unsafe_code)]
fn expected_uid() -> u32 {
    // SAFETY: `geteuid` 无参数、无失败分支且不会修改进程状态。
    unsafe { libc::geteuid() }
}

/// 在指定路径创建/校验当前用户私有的目录（`0700`、非符号链接、属主匹配、不放宽已有权限）。
///
/// - 创建直接使用 `mkdir(0700)` 的原子结果，不在创建前做 `symlink_metadata` 预检；
/// - 随后以 `O_NOFOLLOW | O_DIRECTORY` 打开目录，只通过该 fd 做 `fstat` / `fchmod`：
///   即使路径在校验与改权限之间被替换为符号链接，也不会跟随链接或修改链接目标；
/// - 新建目录经 fd `fchmod(0700)` 归一化 umask 可能造成的权限收缩；已存在目录必须
///   恰为 `0700` 且属主为当前 euid，否则拒绝复用（不放宽既有权限）。
///
/// 已存在但不满足条件的目录直接拒绝复用，避免共享临时目录中的预创建目录/符号链接劫持。
#[cfg(unix)]
pub fn secure_private_dir(dir: &Path) -> Option<PathBuf> {
    secure_private_dir_for_uid(dir, expected_uid())
}

/// [`secure_private_dir`] 的实现，显式传入期望属主 uid（供单元测试覆盖属主不匹配分支）。
#[cfg(unix)]
fn secure_private_dir_for_uid(dir: &Path, expected_uid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    // 不再先 `symlink_metadata` 再 `create`/`set_permissions`：`create` 本身是原子的，
    // EEXIST 一律交给下方 open/fstat 校验（预创建的符号链接会在 O_NOFOLLOW 打开时失败）。
    let created = match builder.create(dir) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(_) => return None,
    };

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC);
    let file = opts.open(dir).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_dir() || meta.uid() != expected_uid {
        return None;
    }

    if created {
        // 仅对刚创建且在 fd 上确认属于当前 uid 的目录做权限归一化（不触碰路径，避免 symlink swap）。
        // 总是经已打开的 fd 执行 fchmod，确保 umask 等不会让新建目录缺少所需权限。
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .ok()?;
        let after = file.metadata().ok()?;
        if !after.is_dir() || after.uid() != expected_uid || after.mode() & 0o7777 != 0o700 {
            return None;
        }
    } else if meta.mode() & 0o7777 != 0o700 {
        // 已存在目录只在权限恰为 0700 时复用；不放宽组/其他用户权限，也不改动用户既有目录。
        return None;
    }
    Some(dir.to_path_buf())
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
    use super::{current_user_tag, secure_private_dir, secure_private_dir_for_uid};
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn test_base(name: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!("tinc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn secure_private_dir_creates_0700_and_rejects_symlinks() {
        let base = test_base("private-dir-test");
        let dir = base.join("ok");
        let secured = secure_private_dir(&dir).expect("create private dir");
        assert_eq!(secured, dir);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(secure_private_dir(&dir).is_some(), "existing valid dir is reusable");

        let link = base.join("link");
        symlink(&dir, &link).unwrap();
        assert!(secure_private_dir(&link).is_none(), "symlink must be rejected");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn secure_private_dir_rejects_files_and_loose_permissions() {
        let base = test_base("private-dir-mode-test");
        let file = base.join("file");
        std::fs::write(&file, b"not a dir").unwrap();
        assert!(secure_private_dir(&file).is_none(), "regular file must be rejected");

        let loose = base.join("loose");
        std::fs::create_dir(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            secure_private_dir(&loose).is_none(),
            "group/other accessible dir must be rejected"
        );

        // 只在权限恰为 0700 时复用；校验通过后不改写既有目录权限。
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(secure_private_dir(&loose).is_some(), "exact 0700 dir is reusable");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[allow(unsafe_code)]
    fn secure_private_dir_requires_current_euid_owner() {
        let base = test_base("private-dir-owner-test");
        let dir = base.join("owned");
        let euid = unsafe { libc::geteuid() };
        // 预期属主不匹配（模拟被其他 uid 预创建的目录）必须拒绝；与 euid 一致且 0700 才可复用。
        assert!(secure_private_dir_for_uid(&dir, euid.wrapping_add(1)).is_none());
        assert!(
            secure_private_dir(&dir).is_some(),
            "0700 dir owned by euid is reusable"
        );
        assert!(secure_private_dir_for_uid(&dir, euid.wrapping_add(1)).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[allow(unsafe_code)]
    fn current_user_tag_is_effective_uid_not_environment_fallback() {
        let euid = unsafe { libc::geteuid() };
        assert_eq!(current_user_tag(), euid.to_string());
        assert!(current_user_tag().parse::<u32>().is_ok());
    }
}
