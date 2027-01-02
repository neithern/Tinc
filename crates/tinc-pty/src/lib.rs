//! Tinc 零 GUI 终端辅助进程与本地后台保活守护进程库（`tinc-pty`）。
//!
//! 提供 Unix Domain Socket 协议信封（[`protocol`]）、事件驱动客户端（[`client`]）
//! 以及单线程 `poll()` 后台守护进程服务端（[`server`]），不依赖任何 GUI 框架。

#![allow(missing_docs, clippy::missing_errors_doc)]

pub mod client;
#[cfg(feature = "md-filter")]
pub mod md_filter;
pub mod protocol;
#[cfg(feature = "md-filter")]
pub mod server;

pub use tinc_support::lock::SweepSummary;
#[cfg(unix)]
pub use tinc_support::lock::{
    ProcessLockGuard, acquire_crash_marker, acquire_process_lock, sweep_dead_socket_dir,
};
#[cfg(unix)]
pub use tinc_support::paths::{
    current_user_tag, secure_private_dir, secure_private_temp_dir, write_atomic, write_atomic_bytes,
};

#[cfg(all(test, unix))]
mod private_dir_tests {
    use super::{current_user_tag, secure_private_dir};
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

        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(secure_private_dir(&loose).is_some(), "exact 0700 dir is reusable");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[allow(unsafe_code)]
    fn current_user_tag_is_effective_uid_not_environment_fallback() {
        // SAFETY: `geteuid` 为无参数只读 POSIX 系统调用。
        let euid = unsafe { libc::geteuid() };
        assert_eq!(current_user_tag(), euid.to_string());
        assert!(current_user_tag().parse::<u32>().is_ok());
    }
}
