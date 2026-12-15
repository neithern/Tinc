//! Tinc 独立配置、会话状态、主题与 Shell 集成目录路径。
//!
//! 目录结构与 Winc 互相独立：
//! - macOS: `~/Library/Application Support/tinc/`
//! - Windows: `%APPDATA%\tinc\`
//! - Linux: `$XDG_CONFIG_HOME/tinc/`（默认 `~/.config/tinc/`）

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static HOME_DIR: OnceLock<Option<String>> = OnceLock::new();

/// 缓存 `$HOME` 环境变量，避免每次路径缩写或展开都重复查锁与分配。
pub(crate) fn cached_home() -> Option<&'static str> {
    HOME_DIR
        .get_or_init(|| std::env::var("HOME").ok().filter(|h| !h.is_empty()))
        .as_deref()
}

/// 判断 `path` 是否为可执行普通文件。
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 返回当前用户的稳定标识（优先读取 `$HOME` 目录的 Unix uid）。
#[cfg(unix)]
pub(crate) fn current_user_tag() -> String {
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
pub(crate) fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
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

/// 在给定目录列表中按顺序查找首个匹配的可执行文件。
pub(crate) fn find_in_dirs<'a>(
    bin: &str,
    dirs: impl IntoIterator<Item = &'a Path>,
) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 原子写入文本文件：先在同目录创建唯一临时文件落盘，再 `rename` 覆盖目标。
///
/// `private` 为 `true` 时，在 Unix 上以 `0600` 权限创建临时文件，确保含环境变量或 IPC 路径的文件
/// 不会被同机其他用户读取（对齐 Winc `0211cfe7`）。
pub(crate) fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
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
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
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
    let result = (|| {
        file.write_all(content.as_bytes())?;
        // 部分网络/虚拟卷不支持完整 fsync，出错时忽略以避免阻断保存。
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

enum AsyncWriteJob {
    Write {
        path: PathBuf,
        content: String,
        private: bool,
    },
    Task(Box<dyn FnOnce() + Send + 'static>),
    Flush(std::sync::mpsc::SyncSender<()>),
}

static ASYNC_WRITER: OnceLock<std::sync::mpsc::Sender<AsyncWriteJob>> = OnceLock::new();

fn async_writer_tx() -> &'static std::sync::mpsc::Sender<AsyncWriteJob> {
    ASYNC_WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<AsyncWriteJob>();
        let _ = std::thread::Builder::new()
            .name("tinc-io-writer".to_owned())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut writes: Vec<(PathBuf, String, bool)> = Vec::new();
                    let mut tasks: Vec<Box<dyn FnOnce() + Send + 'static>> = Vec::new();
                    let mut flushes: Vec<std::sync::mpsc::SyncSender<()>> = Vec::new();

                    let mut push_job = |job: AsyncWriteJob| match job {
                        AsyncWriteJob::Write {
                            path,
                            content,
                            private,
                        } => {
                            if let Some(existing) = writes.iter_mut().find(|(p, _, _)| *p == path) {
                                existing.1 = content;
                                existing.2 = private;
                            } else {
                                writes.push((path, content, private));
                            }
                        }
                        AsyncWriteJob::Task(task) => tasks.push(task),
                        AsyncWriteJob::Flush(ack) => flushes.push(ack),
                    };

                    push_job(first);
                    while let Ok(next) = rx.try_recv() {
                        push_job(next);
                    }
                    for (path, content, private) in writes {
                        let _ = write_atomic(&path, &content, private);
                    }
                    for task in tasks {
                        task();
                    }
                    for ack in flushes {
                        let _ = ack.send(());
                    }
                }
            });
        tx
    })
}

/// 将原子写盘任务投递到单写者后台线程，并对同一路径的积压快照自动去重合并。
pub(crate) fn enqueue_write_atomic(path: PathBuf, content: String, private: bool) {
    let _ = async_writer_tx().send(AsyncWriteJob::Write {
        path,
        content,
        private,
    });
}

/// 将自定义磁盘写回闭包投递到单写者后台线程按序执行。
pub(crate) fn enqueue_write_task(task: impl FnOnce() + Send + 'static) {
    let _ = async_writer_tx().send(AsyncWriteJob::Task(Box::new(task)));
}

/// 等待后台单写者线程排空所有已入队的写盘操作（用于应用退出或打开配置文件前）。
pub(crate) fn flush_async_writes() {
    let Some(tx) = ASYNC_WRITER.get() else {
        return;
    };
    let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
    if tx.send(AsyncWriteJob::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv();
    }
}

/// 返回 Tinc 独立配置根目录（例如 macOS 下的 `~/Library/Application Support/tinc`）。
pub fn config_dir() -> Option<PathBuf> {
    winc_config::files::user_config_root().map(|root| root.join("tinc"))
}

/// 返回 Tinc 独立配置文件 `config.json` 的完整路径。
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.json"))
}

/// 返回 Tinc 会话状态文件 `state.json` 的完整路径。
pub fn state_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("state.json"))
}

/// 返回 Tinc 独立 `herdr-core` 后端配置文件 `hc.json` 的完整路径。
pub fn hc_config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("hc.json"))
}

/// 返回 Tinc 独立交互偏好配置文件 `prefs.json` 的完整路径。
pub fn prefs_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("prefs.json"))
}

/// 返回 Tinc 自定义主题目录 `themes/` 的完整路径。
pub fn themes_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("themes"))
}

/// 返回 Tinc Shell 集成脚本目录 `shell/` 的完整路径。
pub fn shell_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("shell"))
}

/// 返回粘贴截图的本地缓存目录（`$XDG_CACHE_HOME/tinc/paste`，默认 `~/.cache/tinc/paste`）。
pub fn paste_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("tinc").join("paste");
    }
    if let Some(home) = cached_home() {
        return PathBuf::from(home).join(".cache").join("tinc").join("paste");
    }
    std::env::temp_dir().join("tinc").join("paste")
}

/// 返回 OpenSSH `ControlPath` 复用套接字目录（放在 `/tmp` 下以保证路径远小于 macOS 104 字节上限）。
#[cfg(unix)]
pub fn ssh_control_dir() -> Option<PathBuf> {
    let user = std::env::var("USER")
        .ok()
        .map(|u| {
            u.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                .collect::<String>()
        })
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "user".to_owned());
    let dir = PathBuf::from(format!("/tmp/tinc-ssh-{user}"));
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    Some(dir)
}

/// 将路径中的 `$HOME` 前缀缩短为 `~`，便于在标签、列表和设置项中紧凑展示。
pub(crate) fn shorten_home(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(home) = cached_home() {
        if path == home {
            return "~".to_owned();
        }
        if let Some(rest) = path.strip_prefix(home)
            && rest.starts_with('/')
        {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

/// 将 `~` 或 `~/` 前缀展开为 `$HOME` 对应的路径；非波浪号路径原样转为 [`PathBuf`]。
///
/// 仅当输入以 `~` / `~/` 开头且环境变量 `HOME` 未设置或为空时返回 `None`。
pub(crate) fn expand_home(raw: &str) -> Option<PathBuf> {
    if raw == "~" {
        cached_home().map(PathBuf::from)
    } else if let Some(rest) = raw.strip_prefix("~/") {
        cached_home().map(|h| PathBuf::from(h).join(rest))
    } else {
        Some(PathBuf::from(raw))
    }
}

/// 始终使用 POSIX 单引号包裹参数，并将内部 `'` 转义为 `'\''`。
pub(crate) fn shell_quote_single(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// 对路径做 POSIX Shell 安全转义：仅含安全字符时原样返回，否则交由 [`shell_quote_single`] 包裹。
pub(crate) fn shell_quote_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !text.is_empty()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+' | b':' | b'@')
        })
    {
        return text.into_owned();
    }
    shell_quote_single(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_helpers_escape_safely() {
        assert_eq!(shell_quote_single("abc"), "'abc'");
        assert_eq!(shell_quote_single("a'b"), "'a'\\''b'");
        assert_eq!(
            shell_quote_path(Path::new("/usr/local/bin/tinc")),
            "/usr/local/bin/tinc"
        );
        assert_eq!(
            shell_quote_path(Path::new("/tmp/my file's.txt")),
            "'/tmp/my file'\\''s.txt'"
        );
    }

    #[test]
    fn shorten_and_expand_home_roundtrip() {
        assert_eq!(shorten_home(""), "");
        assert_eq!(expand_home("/tmp/demo"), Some(PathBuf::from("/tmp/demo")));
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            assert_eq!(shorten_home(&home), "~");
            assert_eq!(shorten_home(&format!("{home}/sub")), "~/sub");
            assert_eq!(
                shorten_home(&format!("{home}extra")),
                format!("{home}extra")
            );
            assert_eq!(expand_home("~"), Some(PathBuf::from(&home)));
            assert_eq!(expand_home("~/sub"), Some(PathBuf::from(&home).join("sub")));
        }
    }
}
