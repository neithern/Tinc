//! Tinc 零 GUI 终端辅助进程与本地后台保活守护进程库（`tinc-pty`）。
//!
//! 提供 Unix Domain Socket 协议信封（[`protocol`]）、事件驱动客户端（[`client`]）
//! 以及单线程 `poll()` 后台守护进程服务端（[`server`]），不依赖任何 GUI 框架。

#![allow(missing_docs, clippy::missing_errors_doc)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub mod client;
#[cfg(feature = "md-filter")]
pub mod md_filter;
pub mod protocol;
#[cfg(feature = "md-filter")]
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

/// 基于 Unix 内核 `flock(LOCK_EX | LOCK_NB)` 的进程存活锁守卫。
///
/// 锁文件以 `O_CLOEXEC` 打开，保证子进程绝不继承锁描述符；无论宿主进程是正常退出、崩溃还是被
/// `SIGKILL` 强杀，内核关闭进程文件描述符表的瞬间都会原子释放该锁。
#[cfg(unix)]
pub struct ProcessLockGuard {
    file: std::fs::File,
    path: PathBuf,
    unlink_on_drop: bool,
}

#[cfg(unix)]
impl ProcessLockGuard {
    /// 显式标记正常退出：在仍持有独占锁的前提下清空并删除锁文件，随后释放锁描述符。
    pub fn clean_exit(mut self) {
        let _ = self.file.set_len(0);
        let _ = std::fs::remove_file(&self.path);
        self.unlink_on_drop = false;
    }

    /// 关闭 `Drop` 时的自动删除（用于崩溃标记守卫或测试中模拟进程异常崩溃只释放内核 `flock`）。
    pub fn disarm_unlink_on_drop(&mut self) {
        self.unlink_on_drop = false;
    }
}

#[cfg(unix)]
impl Drop for ProcessLockGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        if self.unlink_on_drop {
            let _ = self.file.set_len(0);
            let _ = std::fs::remove_file(&self.path);
        }
        // 显式释放建议锁：防止同进程多线程测试中兄弟线程恰好处于 fork→exec 微秒级窗口而延迟释放锁。
        // SAFETY: `self.file` 持有有效文件描述符，`LOCK_UN` 在删除文件后（或异常析构时）同步释放锁。
        unsafe {
            let _ = libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn try_flock_exclusive_nonblocking(file: &std::fs::File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` 为有效打开文件描述符，`LOCK_EX | LOCK_NB` 非阻塞请求独占建议锁。
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::WouldBlock
        || err.raw_os_error() == Some(libc::EWOULDBLOCK)
        || err.raw_os_error() == Some(libc::EAGAIN)
    {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(unix)]
fn file_matches_path_inode(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(fmeta) = file.metadata() else {
        return false;
    };
    let Ok(pmeta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    fmeta.dev() == pmeta.dev() && fmeta.ino() == pmeta.ino()
}

/// 获取指定路径的非阻塞独占进程存活锁，写入当前 PID 并在 `Drop` 时自动清理锁文件。
///
/// 若锁已被另一存活进程持有或路径非法（如符号链接），返回 `None`。
#[cfg(unix)]
pub fn acquire_process_lock(path: &Path) -> Option<ProcessLockGuard> {
    acquire_lock_inner(path, true).map(|(_, guard)| guard)
}

/// 获取崩溃检测运行标记锁：返回 `(上次是否异常崩溃, 本次锁守卫)`。
///
/// - 若另一存活实例正持有该锁，返回 `(false, None)`（绝不误判为崩溃，也不破坏对方标记）；
/// - 若成功拿到独占锁且既有文件长度 `> 0`，说明上一实例未调用 [`ProcessLockGuard::clean_exit`]
///   即退出（异常崩溃 / `SIGKILL`），返回 `(true, Some(guard))`；
/// - 返回的守卫默认在异常析构时不删文件，仅在显式调用 [`ProcessLockGuard::clean_exit`] 时清理。
#[cfg(unix)]
pub fn acquire_crash_marker(path: &Path) -> (bool, Option<ProcessLockGuard>) {
    match acquire_lock_inner(path, false) {
        Some((had_dirty_content, guard)) => (had_dirty_content, Some(guard)),
        None => (false, None),
    }
}

#[cfg(unix)]
fn acquire_lock_inner(path: &Path, unlink_on_drop: bool) -> Option<(bool, ProcessLockGuard)> {
    use std::io::Seek;
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).ok()?;
    }

    for _ in 0..4 {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let mut file = opts.open(path).ok()?;
        if !try_flock_exclusive_nonblocking(&file).ok()? {
            return None;
        }
        // 防止与前任进程 `unlink` 发生交叉竞态：持锁后复核 fd 与当前路径指向同一 inode。
        if !file_matches_path_inode(&file, path) {
            continue;
        }
        let prev_len = file.metadata().map_or(0, |m| m.len());
        let _ = file.set_len(0);
        let _ = file.seek(std::io::SeekFrom::Start(0));
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();
        return Some((
            prev_len > 0,
            ProcessLockGuard {
                file,
                path: path.to_path_buf(),
                unlink_on_drop,
            },
        ));
    }
    None
}

/// 运行时 Socket 目录死文件扫描结果。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepSummary {
    /// 本次清理掉的已死 `.sock` 数量。
    pub removed_sockets: usize,
    /// 本次清理掉的悬空 `.lock` 或指针文件数量。
    pub removed_aux: usize,
    /// 目录中检测到的其他存活实例数量（不含 `exclude_pid`）。
    pub other_live_instances: usize,
}

#[cfg(unix)]
enum LockState {
    Live,
    Dead(std::fs::File),
    Missing,
}

#[cfg(unix)]
fn probe_lock_file(lock_path: &Path) -> LockState {
    use std::os::unix::fs::OpenOptionsExt;

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = match opts.open(lock_path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return LockState::Missing,
        Err(_) => return LockState::Live,
    };
    match try_flock_exclusive_nonblocking(&file) {
        Ok(true) => {
            if file_matches_path_inode(&file, lock_path) {
                LockState::Dead(file)
            } else {
                LockState::Live
            }
        }
        Ok(false) | Err(_) => LockState::Live,
    }
}

fn parse_trailing_pid(stem: &str) -> Option<u32> {
    stem.rsplit('-').next()?.parse::<u32>().ok()
}

/// 扫描私有运行时目录中以 `sock_prefix` 开头的 `.sock` / `.lock` 及指针文件：
/// - 优先通过同伴 `.lock` 的非阻塞 `flock` 零等待判定宿主进程死活（跨所有协议版本生效）；
/// - 无 `.lock` 的历史遗留 `.sock` 回退 `UnixStream::connect` `ConnectionRefused` 判定；
/// - 自动清理指向已不存在 `.sock` 的 `*.path` / `*.sock-path` 指针文件，并统计其他存活实例数。
#[cfg(unix)]
pub fn sweep_dead_socket_dir(
    dir: &Path,
    sock_prefix: &str,
    exclude_pid: Option<u32>,
) -> SweepSummary {
    use std::os::unix::net::UnixStream;

    let mut summary = SweepSummary::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return summary;
    };
    let mut socks = Vec::new();
    let mut locks = Vec::new();
    let mut pointers = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with(sock_prefix) && name.ends_with(".sock") {
            socks.push((name.to_owned(), path));
        } else if name.starts_with(sock_prefix) && name.ends_with(".lock") {
            locks.push((name.to_owned(), path));
        } else if name.ends_with(".path") || name.ends_with(".sock-path") {
            pointers.push(path);
        }
    }

    for (name, sock_path) in &socks {
        let stem = &name[..name.len() - ".sock".len()];
        if exclude_pid.is_some_and(|pid| parse_trailing_pid(stem) == Some(pid)) {
            continue;
        }
        let lock_path = sock_path.with_extension("lock");
        match probe_lock_file(&lock_path) {
            LockState::Live => {
                summary.other_live_instances += 1;
            }
            LockState::Dead(held_lock) => {
                let _ = std::fs::remove_file(sock_path);
                let _ = held_lock.set_len(0);
                let _ = std::fs::remove_file(&lock_path);
                drop(held_lock);
                summary.removed_sockets += 1;
            }
            LockState::Missing => match UnixStream::connect(sock_path) {
                Ok(_) => {
                    summary.other_live_instances += 1;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) =>
                {
                    let _ = std::fs::remove_file(sock_path);
                    summary.removed_sockets += 1;
                }
                Err(_) => {}
            },
        }
    }

    for (name, lock_path) in &locks {
        let stem = &name[..name.len() - ".lock".len()];
        if exclude_pid.is_some_and(|pid| parse_trailing_pid(stem) == Some(pid)) {
            continue;
        }
        let sock_path = lock_path.with_extension("sock");
        if sock_path.exists() {
            continue;
        }
        if let LockState::Dead(held_lock) = probe_lock_file(lock_path) {
            let _ = held_lock.set_len(0);
            let _ = std::fs::remove_file(lock_path);
            drop(held_lock);
            summary.removed_aux += 1;
        }
    }

    for ptr_path in &pointers {
        if let Ok(raw) = std::fs::read_to_string(ptr_path) {
            let target = raw.trim();
            if !target.is_empty() && !Path::new(target).exists() {
                let _ = std::fs::remove_file(ptr_path);
                summary.removed_aux += 1;
            }
        }
    }

    summary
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
        // SAFETY: `geteuid` 为无参数只读 POSIX 系统调用。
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
        // SAFETY: `geteuid` 为无参数只读 POSIX 系统调用。
        let euid = unsafe { libc::geteuid() };
        assert_eq!(current_user_tag(), euid.to_string());
        assert!(current_user_tag().parse::<u32>().is_ok());
    }

    #[test]
    #[allow(unsafe_code)]
    fn process_lock_sets_cloexec_and_crash_marker_distinguishes_live_crash_and_clean_exit() {
        use std::os::fd::AsRawFd;

        let base = test_base("flock-guard-test");
        let lock_path = base.join("daemon-v4-999.lock");
        let guard = super::acquire_process_lock(&lock_path).expect("acquire process lock");
        // SAFETY: `guard.file` 为有效已打开文件描述符，`F_GETFD` 只读查询标志位。
        let fd_flags = unsafe { libc::fcntl(guard.file.as_raw_fd(), libc::F_GETFD) };
        assert!(fd_flags >= 0 && (fd_flags & libc::FD_CLOEXEC) != 0);
        // 持锁期间重复获取必须立即非阻塞失败。
        assert!(super::acquire_process_lock(&lock_path).is_none());
        drop(guard);
        assert!(!lock_path.exists(), "Drop should unlink standard process lock");

        // 崩溃标记锁：存活持锁不误报崩溃；未 clean_exit 释放锁后下一次准确识别崩溃。
        let marker = base.join("running");
        let (crashed1, m1) = super::acquire_crash_marker(&marker);
        assert!(!crashed1);
        let m1 = m1.expect("first crash marker guard");
        let (concurrent_crashed, m_concurrent) = super::acquire_crash_marker(&marker);
        assert!(!concurrent_crashed);
        assert!(m_concurrent.is_none());

        drop(m1);
        let (crashed2, m2) = super::acquire_crash_marker(&marker);
        assert!(crashed2, "unclean drop must be detected as crash");
        m2.expect("second crash marker guard").clean_exit();
        assert!(!marker.exists());

        let (crashed3, m3) = super::acquire_crash_marker(&marker);
        assert!(!crashed3);
        m3.expect("third crash marker guard").clean_exit();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sweep_dead_socket_dir_cleans_cross_version_dead_files_and_preserves_live() {
        let base = test_base("sweep-dir-test");

        // 1. 存活中的 v4 守护进程：持有 flock，严禁误删。
        let live_sock = base.join("daemon-v4-1001.sock");
        let live_lock = base.join("daemon-v4-1001.lock");
        let _live_guard = super::acquire_process_lock(&live_lock).expect("live lock");
        std::fs::write(&live_sock, b"").unwrap();
        let live_ptr = base.join("active-v4.path");
        std::fs::write(&live_ptr, live_sock.to_string_lossy().as_bytes()).unwrap();

        // 2. 已崩溃的旧协议版本 v2 守护进程：曾留有 .lock 与 .sock，但 flock 已释放。
        let dead_sock = base.join("daemon-v2-2002.sock");
        let dead_lock = base.join("daemon-v2-2002.lock");
        let mut dead_guard = super::acquire_process_lock(&dead_lock).expect("dead lock");
        dead_guard.disarm_unlink_on_drop();
        drop(dead_guard);
        std::fs::write(&dead_sock, b"").unwrap();
        let dead_ptr = base.join("active-v2.path");
        std::fs::write(&dead_ptr, dead_sock.to_string_lossy().as_bytes()).unwrap();

        // 3. 悬空无 .sock 的死 .lock。
        let orphan_lock = base.join("daemon-v3-3003.lock");
        std::fs::write(&orphan_lock, b"3003\n").unwrap();

        let summary = super::sweep_dead_socket_dir(&base, "daemon-v", None);
        assert_eq!(summary.other_live_instances, 1);
        assert_eq!(summary.removed_sockets, 1);
        assert!(summary.removed_aux >= 2);
        assert!(live_sock.exists() && live_lock.exists() && live_ptr.exists());
        assert!(!dead_sock.exists() && !dead_lock.exists() && !dead_ptr.exists());
        assert!(!orphan_lock.exists());

        drop(_live_guard);
        let _ = std::fs::remove_dir_all(&base);
    }
}
