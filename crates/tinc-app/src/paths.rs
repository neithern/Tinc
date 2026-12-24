//! Tinc 独立配置、会话状态、主题与 Shell 集成目录路径。
//!
//! 目录结构与 Winc 互相独立：
//! - macOS: `~/Library/Application Support/tinc/`
//! - Windows: `%APPDATA%\tinc\`
//! - Linux: `$XDG_CONFIG_HOME/tinc/`（默认 `~/.config/tinc/`）

#[cfg(not(unix))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
#[cfg(not(unix))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(unix))]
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

/// 返回当前用户的稳定标识（优先读取 `$HOME` 目录的 Unix uid），直接复用 `tinc_pty::current_user_tag`。
#[cfg(unix)]
pub(crate) fn current_user_tag() -> String {
    tinc_pty::current_user_tag()
}

/// 返回当前用户私有的临时子目录（`0700` 权限且校验非符号链接），直接复用 `tinc_pty::secure_private_temp_dir`。
#[cfg(unix)]
pub(crate) fn secure_private_temp_dir(prefix: &str) -> Option<PathBuf> {
    tinc_pty::secure_private_temp_dir(prefix)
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

/// 原子写入文本文件：Unix 下直接复用 `tinc_pty::write_atomic`。
#[cfg(unix)]
pub(crate) fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
    tinc_pty::write_atomic(path, content, private)
}

/// 原子写入文本文件：先在同目录创建唯一临时文件落盘，再 `rename` 覆盖目标。
#[cfg(not(unix))]
pub(crate) fn write_atomic(path: &Path, content: &str, private: bool) -> std::io::Result<()> {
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

/// 返回 Tinc 自定义主题目录 `themes/` 的完整路径。
pub fn themes_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("themes"))
}

/// 返回 Tinc Shell 集成脚本目录 `shell/` 的完整路径。
pub fn shell_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("shell"))
}

/// 从 `$XDG_CACHE_HOME` / `$HOME` 推导粘贴缓存根目录；缺失或非绝对路径时返回 `None`，
/// **绝不**回退到共享临时目录（避免同机其他用户预建符号链接/目录劫持截图缓存）。
fn paste_cache_base(xdg: Option<&std::ffi::OsStr>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(base) = xdg.map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Some(base);
    }
    home.filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".cache"))
}

/// 在给定缓存根目录下创建/校验最终 `tinc/paste` 叶子目录：Unix 下必须是当前用户拥有的
/// `0700` 真实目录（拒绝符号链接、属主不符或权限过宽），失败时返回 `None`。
fn secure_paste_cache_dir(base: &Path) -> Option<PathBuf> {
    let tinc = base.join("tinc");
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&tinc).ok()?;
        // 既有安装中 `tinc` 目录可能为 0755，仅校验它不是符号链接；最终 `paste` 叶子严格 0700。
        let meta = std::fs::symlink_metadata(&tinc).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
        tinc_pty::secure_private_dir(&tinc.join("paste"))
    }
    #[cfg(not(unix))]
    {
        let dir = tinc.join("paste");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }
}

/// 返回当前用户私有的粘贴截图缓存目录（`$XDG_CACHE_HOME/tinc/paste`，默认 `~/.cache/tinc/paste`）。
///
/// - 目录不存在时以 `0700` 创建；已存在时校验非符号链接、属主为当前用户且权限未放宽；
/// - `$XDG_CACHE_HOME` / `$HOME` 均缺失或目录不安全时返回 `None`，不回退共享临时目录。
pub fn paste_cache_dir() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty());
    let base = paste_cache_base(xdg.as_deref(), cached_home())?;
    secure_paste_cache_dir(&base)
}

/// 返回 OpenSSH `ControlPath` 复用套接字目录路径（不自动创建目录）。
#[cfg(unix)]
pub fn ssh_control_dir_path() -> PathBuf {
    let user = current_user_tag();
    PathBuf::from(format!("/tmp/tinc-ssh-{user}"))
}

/// 返回 OpenSSH `ControlPath` 复用套接字目录（放在 `/tmp` 下以保证路径远小于 macOS 104 字节上限）。
#[cfg(unix)]
pub fn ssh_control_dir() -> Option<PathBuf> {
    // 保留 /tmp 短路径以避开 macOS 104 字节 Unix socket 上限，但复用带属主/符号链接/权限校验的创建逻辑。
    tinc_pty::secure_private_dir(&ssh_control_dir_path())
}

/// 解码 `file://` URI 为本地文件系统路径（遵循 RFC 8089：仅允许空主机名或 `localhost`，拒绝远端主机名）。
#[cfg(unix)]
pub(crate) fn decode_file_uri(uri: &str) -> Option<PathBuf> {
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

    #[test]
    fn paste_cache_base_never_falls_back_to_shared_tmp() {
        use std::ffi::OsStr;
        assert_eq!(paste_cache_base(None, None), None);
        assert_eq!(paste_cache_base(None, Some("")), None);
        assert_eq!(paste_cache_base(Some(OsStr::new("relative/cache")), None), None);
        assert_eq!(
            paste_cache_base(Some(OsStr::new("/var/cache/xdg")), Some("/home/u")),
            Some(PathBuf::from("/var/cache/xdg"))
        );
        assert_eq!(
            paste_cache_base(None, Some("/home/u")),
            Some(PathBuf::from("/home/u/.cache"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn secure_paste_cache_dir_creates_private_leaf_and_rejects_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let base = std::env::temp_dir().join(format!("tinc-paste-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = base.join("cache");
        let dir = secure_paste_cache_dir(&base).expect("should create private paste dir");
        assert_eq!(dir, base.join("tinc").join("paste"));
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_eq!(secure_paste_cache_dir(&base), Some(dir.clone()));

        // 把叶子目录替换为指向受害者目录的符号链接：必须拒绝，且不得改动受害者权限。
        std::fs::remove_dir_all(&dir).unwrap();
        let victim = base.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&victim, &dir).unwrap();
        assert!(secure_paste_cache_dir(&base).is_none());
        let victim_mode = std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777;
        assert_eq!(victim_mode, 0o755);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn decode_file_uri_validates_local_host_and_percent_encoding() {
        assert_eq!(
            decode_file_uri("file:///tmp/my%20project/%E6%B5%8B%E8%AF%95.sh"),
            Some(PathBuf::from("/tmp/my project/测试.sh"))
        );
        assert_eq!(
            decode_file_uri("file://localhost/tmp/demo.txt"),
            Some(PathBuf::from("/tmp/demo.txt"))
        );
        assert_eq!(
            decode_file_uri("file://LOCALHOST/tmp/demo%202.txt"),
            Some(PathBuf::from("/tmp/demo 2.txt"))
        );
        assert_eq!(decode_file_uri("file://remote-host/etc/passwd"), None);
        assert_eq!(decode_file_uri("file://192.168.1.10/etc/passwd"), None);
        assert_eq!(decode_file_uri("https://example.com/a"), None);
    }
}
