//! 终端最近输出的异常退出恢复（与 `tinc-pty` 录制协议及 `winc-config` / `winc-i18n` 对齐）：
//! 每个内置 PTY 窗格对应 `state.json` 旁 `terminals/` 目录中的一个文件；仅在主进程异常崩溃
//! （管道意外断开、未走正常退出路径）时，由辅助进程 `tinc-pty` 在退出收尾时自动原子写入
//! 最近输出（上限 1 MiB）供下次启动回放；正常关闭窗口或退出应用时会丢弃记录，不再恢复上次命令输出。

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::*;

/// 上次的输出最多读入的字节数（1 MiB），与 `tinc-pty` 辅助进程保存的上限一致。
const REPLAY_BYTES: u64 = 1 << 20;

struct ReplayRead {
    path: PathBuf,
    reply: crate::worker::OneshotTx<Vec<u8>>,
}

static REPLAY_WORKER: crate::worker::FifoWorker<ReplayRead> =
    crate::worker::FifoWorker::new("tinc-replay-worker", run_replay_read);

fn run_replay_read(job: ReplayRead) {
    job.reply.send(load_replay_bytes(&job.path));
}

/// 新建或恢复终端窗格时的输出记录参数。
pub(super) struct OutputStart {
    /// 保存的文件名，记在 `TermTab.output` 与 `state.json` 中。
    pub name: String,
    /// 先写回终端的上次输出；新建窗格或文件不存在时为空。
    pub replay: Vec<u8>,
    /// 交给 `tinc-pty` 辅助进程的记录文件路径字节。
    pub record: Vec<u8>,
}

impl TincApp {
    /// 保存终端最近输出的目录；下拉终端、关闭了恢复输出，或无状态路径时返回 `None`。
    pub(super) fn terminal_outputs_dir(&self) -> Option<PathBuf> {
        if self.window_host.flags.is_quick_terminal || self.config.terminal_restore_output == Some(false) {
            return None;
        }
        winc_config::terminal_outputs_dir(state::state_path().as_deref()?)
    }

    /// 为新建或恢复的内置 PTY 窗格准备输出记录与回放数据。
    pub(super) fn start_pane_output(&self, saved: Option<&str>) -> Option<OutputStart> {
        let dir = self.terminal_outputs_dir()?;
        Some(start_output(&dir, saved))
    }

    /// 规划恢复窗格的输出文件；若存在崩溃回放文件，返回待后台读取的路径。
    pub(super) fn start_pane_output_deferred(
        &self,
        saved: Option<&str>,
    ) -> Option<(OutputStart, Option<PathBuf>)> {
        let dir = self.terminal_outputs_dir()?;
        Some(start_output_deferred(&dir, saved))
    }

    /// 将读取崩溃回放的磁盘 I/O 投递到单条复用回放 worker 线程；读完后经 `TincEvent::ReplayReady` 再发 Spawn。
    pub(super) fn defer_replay_spawn(
        &mut self,
        pane_id: u16,
        spawn: ToHelper,
        replay_path: PathBuf,
    ) {
        let shell = self.window_host.shell.clone();
        let wake = Arc::clone(&self.window_host.wake);
        let enqueued = REPLAY_WORKER
            .call(|reply| ReplayRead {
                path: replay_path,
                reply,
            })
            .and_then(|rx| {
                crate::worker::spawn_async(async move {
                    // 即使回放 worker 异常丢弃任务也以空回放推进 Spawn，避免窗格永久卡在 `pending_replays`。
                    let bytes = rx.await.unwrap_or_default();
                    shell.notify_replay_ready(pane_id, bytes);
                    wake();
                })
            })
            .map(crate::worker::TaskHandle::detach)
            .is_some();
        if enqueued {
            self.tabs_state.session_lifecycle.pending_replays
                .insert(pane_id, PendingReplaySpawn { spawn });
        } else {
            // 线程创建失败：退回无回放启动，至少不丢失 Spawn。
            self.spawn_local_on_routed_transport(pane_id, &spawn);
        }
    }

    /// 后台回放就绪：补上崩溃回放后发出延迟的 Spawn。
    pub(crate) fn complete_deferred_replay(&mut self, pane_id: u16, bytes: Vec<u8>) {
        let Some(mut pending) = self.tabs_state.session_lifecycle.pending_replays.remove(&pane_id) else {
            return;
        };
        if self.pane_by_id(pane_id).is_none() {
            return;
        }
        if let ToHelper::Spawn { replay, .. } = &mut pending.spawn {
            *replay = bytes;
        }
        self.spawn_local_on_routed_transport(pane_id, &pending.spawn);
        self.release_idle_daemon_transports();
        self.request_redraw();
    }

    /// 清除所有窗格的输出记录标记，并通知 `tinc-pty` 取消保存且删掉旧文件，
    /// 避免正常关窗或退出时多余落盘（仅异常崩溃退出时由 `tinc-pty` 自动落盘恢复）。
    pub(crate) fn discard_terminal_outputs(&mut self) {
        let mut to_discard = Vec::new();
        for tab in &mut self.tabs_state.tabs {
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

/// 持有崩溃检测运行标记的进程生命周期守卫。
pub(crate) struct RunningMarkerGuard {
    #[cfg(unix)]
    inner: Option<tinc_pty::ProcessLockGuard>,
    #[cfg(not(unix))]
    path: PathBuf,
}

impl RunningMarkerGuard {
    /// 正常退出事件循环时清理运行中标记并释放锁，确保下次启动不会误回放上次命令输出。
    pub(crate) fn mark_clean_exit(self) {
        #[cfg(unix)]
        if let Some(lock) = self.inner {
            lock.clean_exit();
        }
        #[cfg(not(unix))]
        let _ = std::fs::remove_file(self.path);
    }
}

/// 启动时获取崩溃检测运行标记：返回 `(上次是否发生过异常崩溃, 本次运行守卫)`。
///
/// Unix 下基于内核 `flock(LOCK_EX | LOCK_NB)`：
/// - 另一存活实例正持有锁时返回 `(false, None)`，避免多实例误判崩溃；
/// - 进程崩溃或被 `SIGKILL` 时内核自动释放 `flock` 而保留非空标记文件，下次启动即精确识别崩溃。
pub(crate) fn acquire_running_marker(marker: &Path) -> (bool, Option<RunningMarkerGuard>) {
    #[cfg(unix)]
    {
        let (crashed, guard) = tinc_pty::acquire_crash_marker(marker);
        (
            crashed,
            guard.map(|inner| RunningMarkerGuard { inner: Some(inner) }),
        )
    }
    #[cfg(not(unix))]
    {
        let crashed = marker.exists();
        crate::paths::enqueue_write_atomic(
            marker.to_path_buf(),
            format!("{}\n", std::process::id()),
            false,
        );
        (
            crashed,
            Some(RunningMarkerGuard {
                path: marker.to_path_buf(),
            }),
        )
    }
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
    let (mut start, replay_path) = start_output_deferred(dir, saved);
    if let Some(path) = replay_path {
        start.replay = load_replay_bytes(&path);
    }
    start
}

/// 只规划输出文件名/录制路径；回放文件存在时把读取留给后台线程。
pub(super) fn start_output_deferred(dir: &Path, saved: Option<&str>) -> (OutputStart, Option<PathBuf>) {
    let valid_saved = saved.filter(|s| is_safe_output_name(s));
    let name = valid_saved.map_or_else(new_name, str::to_owned);
    let path = dir.join(&name);
    let has_replay = valid_saved.is_some()
        && std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    (
        OutputStart {
            name,
            replay: Vec::new(),
            record: os_bytes(path.as_os_str()),
        },
        has_replay.then_some(path),
    )
}

/// 读取最多 1 MiB 的崩溃回放，并附加恢复提示；可在后台线程调用。
pub(super) fn load_replay_bytes(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| file.take(REPLAY_BYTES).read_to_end(&mut bytes));
    if read.is_ok_and(|n| n > 0) {
        let note = winc_i18n::t!("terminal-output-restored");
        // CAN 中断截断的控制序列。用 47 切屏保留主屏光标，分别清空两屏的 Kitty
        // 键盘栈和 modifyOtherKeys。DECSTR 软复位保留屏幕与回滚内容。
        const RESET: &str = concat!(
            "\x18\x1b[?47h\x1b[<65535u\x1b[>4m\x1b[!p",
            "\x1b[?47l\x1b[<65535u\x1b[>4m\x1b[!p",
            // DECSTR 未覆盖的光标样式、换行、反色、鼠标、焦点、粘贴、同步输出与主题通知。
            "\x1b[0 q\x1b[20l\x1b[?5;1000;1002;1003;1004;1006;2004;2026;2031l",
            "\x1b[?1007h", // 备用屏滚轮转换默认开启。
        );
        bytes.extend_from_slice(RESET.as_bytes());
        bytes.extend_from_slice(b"\r\n\x1b[2m");
        bytes.extend_from_slice(note.as_bytes());
        bytes.extend_from_slice(b"\x1b[0m\r\n");
    } else {
        bytes.clear();
    }
    bytes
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

/// 在后台线程池删掉 `dir` 中不在 `keep` 里的文件（与 Winc `prune_in_background` 保持一致）。
pub(crate) fn prune_in_background(dir: PathBuf, keep: HashSet<String>) {
    if !crate::worker::run_blocking(move || prune_dir(&dir, &keep)) {
        eprintln!(
            "{}",
            crate::i18n::tr(
                "tinc: 无法清理终端输出：后台工作线程启动失败",
                "tinc: failed to prune terminal outputs: failed to start background worker",
            )
        );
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
    use winc_pty::Terminal;
    use winc_pty::input::{Button, Mods, MouseAction, mouse};

    #[test]
    fn replay_resets_input_modes_without_erasing_output() {
        let path = std::env::temp_dir().join(format!("tinc-replay-{}", new_name()));
        std::fs::write(
            &path,
            b"history\r\n1\r\n2\r\n3\r\n4\r\nprimary\
              \x1b[>1u\x1b[>1u\x1b[>4;2m\x1b[?1049hTUI\
              \x1b[>1u\x1b[>4;2m\x1b[?25;1007l\x1b[5 q\
              \x1b[?1;5;66;1000;1002;1003;1004;1006;2004;2026;2031h\x1b[20h\
              \x1b]2;unfinished",
        )
        .unwrap();
        let replay = load_replay_bytes(&path);
        std::fs::remove_file(path).unwrap();

        let mut term = Terminal::new(80, 5, 100);
        let defaults = term.modes();
        term.feed(&replay);
        let frame = term.take_frame().unwrap();
        let mut input = Vec::new();
        assert!(!mouse(
            Button::None,
            MouseAction::Motion,
            (51, 3),
            Mods::default(),
            frame.modes,
            &mut input,
        ));
        assert!(input.is_empty());
        assert_eq!(frame.modes, defaults);
        assert_eq!(frame.keyboard, 0);
        assert!(frame.cursor.visible);
        assert_eq!(frame.cursor.shape, None);
        assert_eq!(frame.cursor.blink, None);
        assert!(!term.syncing());
        term.set_theme(Some(winc_pty::protocol::Theme::default()));
        assert!(term.take_responses().is_empty());
        assert_eq!(term.history(0, 1).1[0].trimmed(), "history");
        let screen = term.screen_text();
        assert!(screen.contains("primary"));
        assert!(screen.contains(winc_i18n::t!("terminal-output-restored")));
        assert!(!screen.contains("TUI"));

        // 两个屏幕各有独立的键盘协议栈，后续全屏程序也应从默认状态开始。
        term.feed(b"\x1b[?1049h");
        assert_eq!(term.take_frame().unwrap().keyboard, 0);
    }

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
        let (crashed, guard1) = acquire_running_marker(&marker);
        assert!(!crashed);
        let guard1 = guard1.expect("first instance acquires running marker");
        assert!(marker.exists());

        // 同一实例仍存活持锁时，另一探测不得误判为崩溃。
        #[cfg(unix)]
        {
            let (concurrent_crashed, concurrent_guard) = acquire_running_marker(&marker);
            assert!(!concurrent_crashed);
            assert!(concurrent_guard.is_none());
        }

        // 未调用 mark_clean_exit 直接析构（模拟进程崩溃释放内核 flock）：下次启动检测到异常退出。
        drop(guard1);
        let (crashed, guard2) = acquire_running_marker(&marker);
        assert!(crashed);
        let guard2 = guard2.expect("second instance acquires running marker after crash");

        // 正常退出后再次启动：标记已清除，不再视为崩溃。
        guard2.mark_clean_exit();
        assert!(!marker.exists());
        let (crashed, guard3) = acquire_running_marker(&marker);
        assert!(!crashed);
        if let Some(g) = guard3 {
            g.mark_clean_exit();
        }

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

    #[test]
    fn deferred_start_does_not_read_replay_until_loader_runs() {
        let dir = std::env::temp_dir().join(format!("tinc-output-deferred-{}", new_name()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved_name = "pane-deferred-1";
        std::fs::write(dir.join(saved_name), b"deferred replay\r\n").unwrap();

        let (start, path) = start_output_deferred(&dir, Some(saved_name));
        assert_eq!(start.name, saved_name);
        assert!(start.replay.is_empty());
        let path = path.expect("existing replay path");
        let loaded = load_replay_bytes(&path);
        assert!(String::from_utf8_lossy(&loaded).starts_with("deferred replay\r\n"));
        assert_eq!(loaded, start_output(&dir, Some(saved_name)).replay);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
