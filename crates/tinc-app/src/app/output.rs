//! 终端最近输出的异常退出恢复（复用 Winc `winc-pty`、`winc-config` 与 `winc-i18n` 机制）：
//! 每个内置 PTY 窗格对应 `state.json` 旁 `terminals/` 目录中的一个文件；仅在主进程异常崩溃
//! （管道意外断开、未走正常退出路径）时，由辅助进程 `winc-pty` 在 `Helper::finish` 自动原子写入
//! 最近输出（上限 1 MiB）供下次启动回放；正常关闭窗口或退出应用时会丢弃记录，不再恢复上次命令输出。

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::*;

/// 上次的输出最多读入的字节数（1 MiB），与 `winc-pty` 辅助进程保存的上限一致。
const REPLAY_BYTES: u64 = 1 << 20;

/// 新建或恢复终端窗格时的输出记录参数。
pub(super) struct OutputStart {
    /// 保存的文件名，记在 `TermTab.output` 与 `state.json` 中。
    pub name: String,
    /// 先写回终端的上次输出；新建窗格或文件不存在时为空。
    pub replay: Vec<u8>,
    /// 交给 `winc-pty` 辅助进程的记录文件路径字节。
    pub record: Vec<u8>,
}

impl TincApp {
    /// 保存终端最近输出的目录；下拉终端、关闭了恢复输出，或无状态路径时返回 `None`。
    pub(super) fn terminal_outputs_dir(&self) -> Option<PathBuf> {
        if self.is_quick_terminal || self.config.terminal_restore_output == Some(false) {
            return None;
        }
        winc_config::terminal_outputs_dir(state::state_path().as_deref()?)
    }

    /// 为新建或恢复的内置 PTY 窗格准备输出记录与回放数据。
    pub(super) fn start_pane_output(&self, saved: Option<&str>) -> Option<OutputStart> {
        let dir = self.terminal_outputs_dir()?;
        Some(start_output(&dir, saved))
    }

    /// 清除所有窗格的输出记录标记，并通知 `winc-pty` 取消保存且删掉旧文件，
    /// 避免正常关窗或退出时多余落盘（仅异常崩溃退出时由 `winc-pty::Helper::finish` 自动落盘恢复）。
    pub(crate) fn discard_terminal_outputs(&mut self) {
        let mut to_discard = Vec::new();
        for tab in &mut self.tabs {
            if tab.output.take().is_some() {
                to_discard.push(tab.id);
            }
            if let Some(split) = &mut tab.split {
                for other in &mut split.others {
                    if other.output.take().is_some() {
                        to_discard.push(other.id);
                    }
                }
            }
        }
        for id in to_discard {
            self.send_to_pane_transport(
                id,
                &ToHelper::Record {
                    tab: id,
                    save: false,
                },
            );
        }
    }

    /// 设置中关闭「异常退出后恢复输出」后：停止所有窗格记录，并在后台清理已保存的输出文件。
    pub(crate) fn stop_terminal_outputs(&mut self) {
        self.discard_terminal_outputs();
        if let Some(dir) = state::state_path()
            .as_deref()
            .and_then(winc_config::terminal_outputs_dir)
        {
            prune_in_background(dir, HashSet::new());
        }
    }
}

impl Drop for TincApp {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.discard_terminal_outputs();
        }
    }
}

/// 返回用于区分正常退出与异常崩溃的运行中标记文件路径（位于 `state.json` 同目录）。
pub(crate) fn running_marker_path() -> Option<PathBuf> {
    state::state_path().map(|p| p.with_file_name("running"))
}

/// 启动时登记运行中标记：若上次遗留了标记文件说明发生过异常退出/崩溃，返回 `true`。
/// 标记内容通过后台单写者异步原子落盘，避免阻塞首帧前主线程 I/O。
pub(crate) fn mark_session_started(marker: &Path) -> bool {
    let crashed = marker.exists();
    crate::paths::enqueue_write_atomic(
        marker.to_path_buf(),
        format!("{}\n", std::process::id()),
        false,
    );
    crashed
}

/// 正常退出事件循环时移除运行中标记，确保下次启动不会回放上次命令输出。
pub(crate) fn mark_clean_exit(marker: &Path) {
    let _ = std::fs::remove_file(marker);
}

fn is_safe_output_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// 准备终端输出记录与回放（与 `winc-app/src/app/terminal/output.rs::start_output` 保持一致）：
/// 恢复会话时沿用上次的文件名 `saved`，读出其中最多 1 MiB 的输出并在末尾附加一行淡色说明；
/// 新建窗格或无旧文件名时生成新的唯一文件名。
pub(super) fn start_output(dir: &Path, saved: Option<&str>) -> OutputStart {
    let valid_saved = saved.filter(|s| is_safe_output_name(s));
    let name = valid_saved.map_or_else(new_name, str::to_owned);
    let path = dir.join(&name);
    let mut bytes = Vec::new();
    if valid_saved.is_some()
        && std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
    {
        let read = std::fs::File::open(&path)
            .and_then(|file| file.take(REPLAY_BYTES).read_to_end(&mut bytes));
        if read.is_ok_and(|n| n > 0) {
            let note = winc_i18n::t!("terminal-output-restored");
            // 崩溃前可能处于备用屏幕或隐藏光标状态，先复位常见终端模式再打印提示。
            bytes.extend_from_slice(
                format!("\r\n\x1b[?1049l\x1b[?25h\x1b[?1000l\x1b[0m\x1b[0;2m{note}\x1b[0m\r\n")
                    .as_bytes(),
            );
        } else {
            bytes.clear();
        }
    }
    OutputStart {
        name,
        replay: bytes,
        record: os_bytes(path.as_os_str()),
    }
}

/// 清理 `dir` 中不在 `keep` 里的孤立输出文件以及未写完的临时文件。
fn prune_dir(dir: &Path, keep: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| keep.contains(name)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 在后台线程删掉 `dir` 中不在 `keep` 里的文件（与 Winc `prune_in_background` 保持一致）。
pub(crate) fn prune_in_background(dir: PathBuf, keep: HashSet<String>) {
    let spawned = std::thread::Builder::new()
        .name("tinc-terminal-outputs".to_owned())
        .spawn(move || prune_dir(&dir, &keep));
    if let Err(error) = spawned {
        eprintln!("{}", crate::i18n::tr_fmt!("tinc: 无法清理终端输出：{error}", "tinc: 無法清理終端機輸出：{error}", "tinc: failed to prune terminal outputs: {error}"));
    }
}

/// 生成新的唯一输出文件名：时间（纳秒）、进程号与递增计数，只含字母、数字与 `-`。
fn new_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{now:x}-{:x}-{n:x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_output_replays_saved_bytes_with_restored_notice() {
        let dir = std::env::temp_dir().join(format!("tinc-output-test-{}", new_name()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved_name = "pane-saved-1";
        std::fs::write(dir.join(saved_name), b"hello from previous session\r\n").unwrap();

        let fresh = start_output(&dir, None);
        assert!(!fresh.name.is_empty());
        assert!(fresh.replay.is_empty());
        assert!(!fresh.record.is_empty());

        let restored = start_output(&dir, Some(saved_name));
        assert_eq!(restored.name, saved_name);
        let text = String::from_utf8_lossy(&restored.replay);
        assert!(text.starts_with("hello from previous session\r\n"));
        assert!(text.contains(winc_i18n::t!("terminal-output-restored")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_dir_removes_orphans_and_keeps_active_files() {
        let dir = std::env::temp_dir().join(format!("tinc-prune-test-{}", new_name()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("keep-1"), b"a").unwrap();
        std::fs::write(dir.join("orphan-1"), b"b").unwrap();
        std::fs::write(dir.join("keep-1.partial"), b"c").unwrap();

        let keep: HashSet<String> = ["keep-1".to_owned()].into_iter().collect();
        prune_dir(&dir, &keep);

        assert!(dir.join("keep-1").exists());
        assert!(!dir.join("orphan-1").exists());
        assert!(!dir.join("keep-1.partial").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_marker_detects_crash_and_clears_on_clean_exit() {
        let dir = std::env::temp_dir().join(format!("tinc-running-test-{}", new_name()));
        let marker = dir.join("running");

        // 首次启动：无残留标记，不视为崩溃。
        assert!(!mark_session_started(&marker));
        crate::paths::flush_async_writes();
        assert!(marker.exists());

        // 未调用 mark_clean_exit 即再次启动：检测到上次异常退出。
        assert!(mark_session_started(&marker));
        crate::paths::flush_async_writes();

        // 正常退出后再次启动：标记已清除，不再视为崩溃。
        mark_clean_exit(&marker);
        assert!(!marker.exists());
        assert!(!mark_session_started(&marker));
        crate::paths::flush_async_writes();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_output_rejects_path_traversal_names() {
        let dir = std::env::temp_dir().join(format!("tinc-output-traversal-{}", new_name()));
        let secret = dir.join("secret.txt");
        let sub = dir.join("outputs");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&secret, b"TOP_SECRET").unwrap();

        let started = start_output(&sub, Some("../secret.txt"));
        assert_ne!(started.name, "../secret.txt");
        assert!(started.replay.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
