//! Tinc 配置路径与客户端/CLI 共用的安全路径、文件原子写入工具。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(unix))]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(unix)]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
static HOME_DIR: OnceLock<Option<String>> = OnceLock::new();

/// 缓存 `$HOME` 环境变量，避免每次路径缩写或展开都重复查锁与分配。
pub fn cached_home() -> Option<&'static str> {
    HOME_DIR
        .get_or_init(|| std::env::var("HOME").ok().filter(|h| !h.is_empty()))
        .as_deref()
}

/// 返回 Tinc 独立配置根目录（例如 macOS 下的 `~/Library/Application Support/tinc`）。
///
/// 与 `winc-config::files::user_config_root` 保持同一平台规则，但不引入完整配置解析依赖。
pub fn config_dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library").join("Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))
    };
    base.map(|root| root.join("tinc"))
}

/// 返回 Tinc 独立配置文件 `config.json` 的完整路径。
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.json"))
}

/// 返回当前用户的稳定标识：Unix 下为进程有效 uid 的十进制字符串。
#[cfg(unix)]
pub fn current_user_tag() -> String {
    // SAFETY: `geteuid` 无参数、无失败分支且不会修改进程状态。
    unsafe { libc::geteuid() }.to_string()
}

/// 非 Unix 平台返回环境变量用户名作为标签。
#[cfg(not(unix))]
pub fn current_user_tag() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".to_owned())
}

#[cfg(unix)]
fn expected_uid() -> u32 {
    // SAFETY: `geteuid` 无参数、无失败分支且不会修改进程状态。
    unsafe { libc::geteuid() }
}

/// 在指定路径创建/校验当前用户私有的目录（`0700`、非符号链接、属主匹配、不放宽已有权限）。
#[cfg(unix)]
pub fn secure_private_dir(dir: &Path) -> Option<PathBuf> {
    secure_private_dir_for_uid(dir, expected_uid())
}

#[cfg(unix)]
fn secure_private_dir_for_uid(dir: &Path, expected_uid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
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
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .ok()?;
        let after = file.metadata().ok()?;
        if !after.is_dir() || after.uid() != expected_uid || after.mode() & 0o7777 != 0o700 {
            return None;
        }
    } else if meta.mode() & 0o7777 != 0o700 {
        return None;
    }
    Some(dir.to_path_buf())
}

/// 返回当前用户私有的临时子目录（`0700` 权限且校验非符号链接/属主），消除共享临时目录竞态。
#[cfg(unix)]
pub fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
    let user = current_user_tag();
    let dir = std::env::temp_dir().join(format!("{prefix}-{user}"));
    secure_private_dir(&dir)
}

/// 非 Unix 平台返回临时目录下的用户前缀目录。
#[cfg(not(unix))]
pub fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", current_user_tag()));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// 原子写入文本文件：先在同目录创建唯一临时文件落盘，再 `rename` 覆盖目标。
#[cfg(unix)]
pub fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
    write_atomic_bytes(path, content.as_bytes(), private)
}

/// 原子写入任意字节文件：确保父目录存在 → 同目录唯一临时文件 → `rename` 覆盖目标。
#[cfg(unix)]
pub fn write_atomic_bytes(path: &Path, content: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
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

/// 原子写入文本文件：先在同目录创建唯一临时文件落盘，再 `rename` 覆盖目标。
#[cfg(not(unix))]
pub fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
    use std::io::Write;
    let _ = private;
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
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };
    let result = (|| {
        file.write_all(content.as_bytes())?;
        let _ = file.sync_data();
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// 将 `~` 或 `~/` 前缀展开为 `$HOME` 对应的路径；非波浪号路径原样转为 [`PathBuf`]。
pub fn expand_home(raw: &str) -> Option<PathBuf> {
    if raw == "~" {
        cached_home().map(PathBuf::from)
    } else if let Some(rest) = raw.strip_prefix("~/") {
        cached_home().map(|h| PathBuf::from(h).join(rest))
    } else {
        Some(PathBuf::from(raw))
    }
}

/// 解码 `file://` URI 为本地文件系统路径（仅允许空主机名或 `localhost`）。
#[cfg(unix)]
pub fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let path_part = &rest[slash..];
    let mut bytes = Vec::with_capacity(path_part.len());
    let mut iter = path_part.bytes();
    while let Some(b) = iter.next() {
        if b == b'%' {
            let hex = [iter.next()?, iter.next()?];
            let hex = std::str::from_utf8(&hex).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// 非 Unix 平台仅接受 `file:///` 开头的本地路径。
#[cfg(not(unix))]
pub fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    uri.strip_prefix("file://").map(PathBuf::from)
}

/// 返回用于单实例唤醒与 socket 发现的当前用户私有 IPC 目录路径（不创建目录）。
pub fn ipc_dir_path() -> PathBuf {
    std::env::temp_dir().join(format!("tinc-ipc-{}", current_user_tag()))
}

/// 返回活跃 Tinc GUI 实例记录的 Socket 指针文件路径（不创建目录）。
pub fn ipc_pointer_path() -> PathBuf {
    #[cfg(unix)]
    {
        ipc_dir_path().join("active.sock-path")
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join(format!("tinc-{}.sock-path", current_user_tag()))
    }
}
