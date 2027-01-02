//! 基于 Unix 内核 `flock(LOCK_EX | LOCK_NB)` 的进程存活锁与运行时 Socket 目录清理工具。

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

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
    use std::io::{Seek, Write};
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

#[cfg(unix)]
fn parse_trailing_pid(stem: &str) -> Option<u32> {
    stem.rsplit('-').next()?.parse::<u32>().ok()
}

/// 判定指针文件当前是否指向一个存活的 Unix Socket（先查同伴 `.lock` 的 `flock`，缺失时回退连接探活）。
#[cfg(unix)]
pub fn is_live_socket_pointer(pointer_path: &Path) -> bool {
    use std::os::unix::net::UnixStream;

    let Ok(raw) = std::fs::read_to_string(pointer_path) else {
        return false;
    };
    let target = raw.trim();
    if target.is_empty() {
        return false;
    }
    let sock_path = Path::new(target);
    if !sock_path.exists() {
        return false;
    }
    let lock_path = sock_path.with_extension("lock");
    match probe_lock_file(&lock_path) {
        LockState::Live => true,
        LockState::Dead(held_lock) => {
            // 立即释放锁，避免意外长期持有；该实例已死，指针可被新实例接管。
            drop(held_lock);
            false
        }
        LockState::Missing => UnixStream::connect(sock_path).is_ok(),
    }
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
mod tests {
    use super::*;

    fn test_base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("tinc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn process_lock_sets_cloexec_and_crash_marker_distinguishes_live_crash_and_clean_exit() {
        use std::os::fd::AsRawFd;

        let base = test_base("flock-guard-test");
        let lock_path = base.join("daemon-v4-999.lock");
        let guard = acquire_process_lock(&lock_path).expect("acquire process lock");
        // SAFETY: `guard.file` 为有效已打开文件描述符，`F_GETFD` 只读查询标志位。
        let fd_flags = unsafe { libc::fcntl(guard.file.as_raw_fd(), libc::F_GETFD) };
        assert!(fd_flags >= 0 && (fd_flags & libc::FD_CLOEXEC) != 0);
        // 持锁期间重复获取必须立即非阻塞失败。
        assert!(acquire_process_lock(&lock_path).is_none());
        drop(guard);
        assert!(!lock_path.exists(), "Drop should unlink standard process lock");

        // 崩溃标记锁：存活持锁不误报崩溃；未 clean_exit 释放锁后下一次准确识别崩溃。
        let marker = base.join("running");
        let (crashed1, m1) = acquire_crash_marker(&marker);
        assert!(!crashed1);
        let m1 = m1.expect("first crash marker guard");
        let (concurrent_crashed, m_concurrent) = acquire_crash_marker(&marker);
        assert!(!concurrent_crashed);
        assert!(m_concurrent.is_none());

        drop(m1);
        let (crashed2, m2) = acquire_crash_marker(&marker);
        assert!(crashed2, "unclean drop must be detected as crash");
        m2.expect("second crash marker guard").clean_exit();
        assert!(!marker.exists());

        let (crashed3, m3) = acquire_crash_marker(&marker);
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
        let _live_guard = acquire_process_lock(&live_lock).expect("live lock");
        std::fs::write(&live_sock, b"").unwrap();
        let live_ptr = base.join("active-v4.path");
        std::fs::write(&live_ptr, live_sock.to_string_lossy().as_bytes()).unwrap();

        // 2. 已崩溃的旧协议版本 v2 守护进程：曾留有 .lock 与 .sock，但 flock 已释放。
        let dead_sock = base.join("daemon-v2-2002.sock");
        let dead_lock = base.join("daemon-v2-2002.lock");
        let mut dead_guard = acquire_process_lock(&dead_lock).expect("dead lock");
        dead_guard.disarm_unlink_on_drop();
        drop(dead_guard);
        std::fs::write(&dead_sock, b"").unwrap();
        let dead_ptr = base.join("active-v2.path");
        std::fs::write(&dead_ptr, dead_sock.to_string_lossy().as_bytes()).unwrap();

        // 3. 悬空无 .sock 的死 .lock。
        let orphan_lock = base.join("daemon-v3-3003.lock");
        std::fs::write(&orphan_lock, b"3003\n").unwrap();

        let summary = sweep_dead_socket_dir(&base, "daemon-v", None);
        assert_eq!(summary.other_live_instances, 1);
        assert_eq!(summary.removed_sockets, 1);
        assert!(summary.removed_aux >= 2);
        assert!(live_sock.exists() && live_lock.exists() && live_ptr.exists());
        assert!(!dead_sock.exists() && !dead_lock.exists() && !dead_ptr.exists());
        assert!(!orphan_lock.exists());

        drop(_live_guard);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn is_live_socket_pointer_distinguishes_live_and_dead_locks() {
        let base = test_base("live-ptr-test");
        let ptr = base.join("active.sock-path");
        let sock = base.join("tinc-1234.sock");
        let lock = base.join("tinc-1234.lock");

        assert!(!is_live_socket_pointer(&ptr));

        std::fs::write(&sock, b"").unwrap();
        std::fs::write(&ptr, sock.to_string_lossy().as_bytes()).unwrap();
        let mut guard = acquire_process_lock(&lock).expect("lock");
        assert!(is_live_socket_pointer(&ptr));

        guard.disarm_unlink_on_drop();
        drop(guard);
        assert!(!is_live_socket_pointer(&ptr));

        let _ = std::fs::remove_dir_all(&base);
    }
}
